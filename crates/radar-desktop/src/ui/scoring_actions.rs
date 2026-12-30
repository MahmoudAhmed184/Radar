use crate::scoring::{ScoringRefinementProviders, draft_proposal_for_job, evaluate_and_draft_job};
use crate::ui::state::{AppState, SidebarView, ToastItem};
use chrono::{Duration, Utc};
use radar_core::{
    ApplyAuditEntry, ApplyDecisionKind, ApplyDecisionRecord, ApplyPolicy, ClientMetrics,
    DraftStatus, ExecutionMode, FreelancerProfile, GeminiLlmClient, LinterFlag, PREFILL_TTL_SECS,
    Platform, PrefillRequest, ProposalDraft, ScoreTier, compute_weighted_score, generate_uuid_v4,
    lint_proposal_draft_with_min_chars, score_job_static, truncate_utc_secs,
};
use radar_storage::DraftSaveOutcome;
use rune::TextEdit;

/// Completed background task outcome for Stage 1/2a/2b scoring or draft regeneration (`#23`).
pub(crate) enum ScoringAsyncResult {
    Evaluated {
        job_id: i64,
        result: Box<Result<crate::scoring::EvaluateJobOutcome, String>>,
    },
    Regenerated {
        draft_id: i64,
        job_id: i64,
        result: Result<DraftSaveOutcome, String>,
    },
}

fn parse_csv_list(raw: &str) -> Vec<String> {
    raw.split([',', '،', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

fn format_opt_f64(val: Option<f64>) -> String {
    val.map(|v| {
        if (v - v.round()).abs() < 1e-6 {
            format!("{:.0}", v.round())
        } else {
            format!("{v:.2}")
        }
    })
    .unwrap_or_default()
}

fn format_opt_u32(val: Option<u32>) -> String {
    val.map(|v| v.to_string()).unwrap_or_default()
}

fn parse_opt_f64(raw: &str, label: &str) -> Result<Option<f64>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let v = trimmed
        .parse::<f64>()
        .map_err(|_| format!("{label} must be a valid number."))?;
    if !v.is_finite() || v < 0.0 {
        return Err(format!("{label} must be non-negative."));
    }
    Ok(Some(v))
}

fn parse_opt_u32(raw: &str, label: &str) -> Result<Option<u32>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    trimmed
        .parse::<u32>()
        .map(Some)
        .map_err(|_| format!("{label} must be a whole number."))
}

fn parse_req_u32(raw: &str, label: &str) -> Result<u32, String> {
    raw.trim()
        .parse::<u32>()
        .map_err(|_| format!("{label} must be a whole number."))
}

fn parse_req_u8_pct(raw: &str, label: &str) -> Result<u8, String> {
    let v = raw
        .trim()
        .parse::<u8>()
        .map_err(|_| format!("{label} must be between 0 and 100."))?;
    if v > 100 {
        return Err(format!("{label} must be between 0 and 100."));
    }
    Ok(v)
}

impl AppState {
    /// Loads `#23` freelancer hard-gate profile, prefill-only apply policy, cached decisions,
    /// and audit log rows from `DesktopStore`.
    pub fn reload_scoring_from_store(&mut self) {
        let Some(engine) = self.engine.clone() else {
            return;
        };
        if let Ok(fp) = engine.store.get_freelancer_profile() {
            self.freelancer_profile = fp;
        }
        if let Ok(pol) = engine.store.get_apply_policy() {
            self.apply_policy = pol;
        }
        if !self.any_scoring_input_focused() {
            self.sync_scoring_inputs_from_models();
        }
        if let Ok(decisions) = engine.store.list_latest_apply_decisions() {
            self.apply_decisions = decisions;
        }
        if let Ok(log) = engine.store.list_apply_audit_log(50) {
            self.apply_audit_log = log;
        }
        if let Ok(as_log) = engine.store.list_automation_audit_log(15) {
            self.auto_submit_audit_log = as_log;
        }
        self.sync_quota_inputs_from_state();
    }

    fn any_scoring_input_focused(&self) -> bool {
        [
            &self.fp_min_budget_input,
            &self.fp_max_budget_input,
            &self.fp_min_days_input,
            &self.fp_max_days_input,
            &self.fp_target_skills_input,
            &self.fp_preferred_langs_input,
            &self.fp_hard_exclusions_input,
            &self.fp_khamsat_cats_input,
            &self.pol_min_score_input,
            &self.pol_draft_threshold_input,
            &self.pol_high_threshold_input,
            &self.pol_mid_threshold_input,
            &self.pol_weight_client_trust_input,
            &self.pol_weight_fit_input,
            &self.pol_weight_budget_input,
            &self.pol_min_hiring_rate_input,
            &self.pol_min_age_days_input,
            &self.pol_daily_cap_input,
            &self.pol_cooldown_secs_input,
            &self.pol_credit_floor_input,
            &self.pol_active_limit_input,
            &self.pol_max_open_input,
            &self.pol_max_in_progress_input,
            &self.pol_max_comms_input,
            &self.pol_max_offers_input,
            &self.pol_style_limit_input,
            &self.pol_max_example_chars_input,
            &self.pol_quota_stale_hours_input,
        ]
        .into_iter()
        .any(|input| input.focused)
    }

    pub(crate) fn sync_scoring_inputs_from_models(&mut self) {
        let fp = &self.freelancer_profile;
        let pol = &self.apply_policy;
        self.fp_min_budget_input = TextEdit::new(format_opt_f64(fp.min_budget));
        self.fp_max_budget_input = TextEdit::new(format_opt_f64(fp.max_budget));
        self.fp_min_days_input = TextEdit::new(format_opt_u32(fp.min_delivery_days));
        self.fp_max_days_input = TextEdit::new(format_opt_u32(fp.max_delivery_days));
        self.fp_target_skills_input = TextEdit::new(fp.target_skills.join(", "));
        self.fp_preferred_langs_input = TextEdit::new(fp.preferred_languages.join(", "));
        self.fp_hard_exclusions_input = TextEdit::new(fp.hard_exclusions.join(", "));
        self.fp_khamsat_cats_input = TextEdit::new(fp.khamsat_categories.join(", "));
        self.fp_available = fp.available;
        self.pol_min_score_input = TextEdit::new(pol.min_llm_score.to_string());
        self.pol_draft_threshold_input = TextEdit::new(pol.draft_threshold.to_string());
        self.pol_high_threshold_input = TextEdit::new(pol.high_score_threshold.to_string());
        self.pol_mid_threshold_input = TextEdit::new(pol.mid_score_threshold.to_string());
        self.pol_weight_client_trust_input = TextEdit::new(pol.weight_client_trust.to_string());
        self.pol_weight_fit_input = TextEdit::new(pol.weight_fit.to_string());
        self.pol_weight_budget_input = TextEdit::new(pol.weight_budget.to_string());
        self.pol_min_hiring_rate_input = TextEdit::new(format_opt_f64(Some(pol.min_hiring_rate)));
        self.pol_min_age_days_input = TextEdit::new(pol.min_account_age_days.to_string());
        self.pol_daily_cap_input = TextEdit::new(pol.daily_cap_cairo.to_string());
        self.pol_cooldown_secs_input = TextEdit::new(pol.cooldown_base_secs.to_string());
        self.pol_credit_floor_input = TextEdit::new(pol.credit_floor.to_string());
        self.pol_active_limit_input = TextEdit::new(pol.active_project_limit.to_string());
        self.pol_max_open_input = TextEdit::new(format_opt_u32(pol.max_open_projects));
        self.pol_max_in_progress_input =
            TextEdit::new(format_opt_u32(pol.max_in_progress_projects));
        self.pol_max_comms_input = TextEdit::new(format_opt_u32(pol.max_ongoing_communications));
        self.pol_max_offers_input = TextEdit::new(format_opt_u32(pol.max_offers));
        self.pol_style_limit_input = TextEdit::new(pol.style_example_limit.to_string());
        self.pol_max_example_chars_input = TextEdit::new(pol.max_example_chars.to_string());
        self.pol_quota_stale_hours_input = TextEdit::new(pol.quota_stale_hours.to_string());
        self.pol_allow_new_client = pol.allow_new_client_metrics;
        self.pol_allow_missing_client = pol.allow_missing_client_metrics;
        self.pol_allow_missing_budget = pol.allow_missing_budget;
        self.pol_enforce_account_guardrails = pol.enforce_account_guardrails;
        self.pol_system_prompt_id = pol.system_prompt_id;
    }

    fn scoring_inputs_match_models(&self) -> bool {
        fn eq_csv(raw: &str, items: &[String]) -> bool {
            let mut actual = raw.trim().split(", ").filter(|s| !s.is_empty());
            let mut expected = items.iter().map(String::as_str);
            loop {
                match (actual.next(), expected.next()) {
                    (None, None) => return true,
                    (Some(a), Some(b)) if a == b => continue,
                    _ => return false,
                }
            }
        }
        fn eq_u32(raw: &str, expected: u32) -> bool {
            raw.trim().parse::<u32>().ok() == Some(expected)
        }
        fn eq_opt_u32(raw: &str, expected: Option<u32>) -> bool {
            let t = raw.trim();
            match expected {
                None => t.is_empty(),
                Some(v) => t.parse::<u32>().ok() == Some(v),
            }
        }
        fn eq_opt_f64(raw: &str, expected: Option<f64>) -> bool {
            let t = raw.trim();
            match expected {
                None => t.is_empty(),
                Some(v) => t.parse::<f64>().ok().is_some_and(|p| (p - v).abs() < 1e-6),
            }
        }
        let fp = &self.freelancer_profile;
        let pol = &self.apply_policy;
        self.fp_available == fp.available
            && self.pol_allow_new_client == pol.allow_new_client_metrics
            && self.pol_allow_missing_client == pol.allow_missing_client_metrics
            && self.pol_allow_missing_budget == pol.allow_missing_budget
            && self.pol_enforce_account_guardrails == pol.enforce_account_guardrails
            && self.pol_system_prompt_id == pol.system_prompt_id
            && eq_opt_f64(&self.fp_min_budget_input.text, fp.min_budget)
            && eq_opt_f64(&self.fp_max_budget_input.text, fp.max_budget)
            && eq_opt_u32(&self.fp_min_days_input.text, fp.min_delivery_days)
            && eq_opt_u32(&self.fp_max_days_input.text, fp.max_delivery_days)
            && eq_csv(&self.fp_target_skills_input.text, &fp.target_skills)
            && eq_csv(&self.fp_preferred_langs_input.text, &fp.preferred_languages)
            && eq_csv(&self.fp_hard_exclusions_input.text, &fp.hard_exclusions)
            && eq_csv(&self.fp_khamsat_cats_input.text, &fp.khamsat_categories)
            && eq_u32(&self.pol_min_score_input.text, u32::from(pol.min_llm_score))
            && eq_u32(
                &self.pol_draft_threshold_input.text,
                u32::from(pol.draft_threshold),
            )
            && eq_u32(
                &self.pol_high_threshold_input.text,
                u32::from(pol.high_score_threshold),
            )
            && eq_u32(
                &self.pol_mid_threshold_input.text,
                u32::from(pol.mid_score_threshold),
            )
            && eq_u32(
                &self.pol_weight_client_trust_input.text,
                u32::from(pol.weight_client_trust),
            )
            && eq_u32(&self.pol_weight_fit_input.text, u32::from(pol.weight_fit))
            && eq_u32(
                &self.pol_weight_budget_input.text,
                u32::from(pol.weight_budget),
            )
            && eq_opt_f64(
                &self.pol_min_hiring_rate_input.text,
                Some(pol.min_hiring_rate),
            )
            && eq_u32(&self.pol_min_age_days_input.text, pol.min_account_age_days)
            && eq_u32(&self.pol_daily_cap_input.text, pol.daily_cap_cairo)
            && eq_u32(&self.pol_cooldown_secs_input.text, pol.cooldown_base_secs)
            && eq_u32(&self.pol_credit_floor_input.text, pol.credit_floor)
            && eq_u32(&self.pol_active_limit_input.text, pol.active_project_limit)
            && eq_opt_u32(&self.pol_max_open_input.text, pol.max_open_projects)
            && eq_opt_u32(
                &self.pol_max_in_progress_input.text,
                pol.max_in_progress_projects,
            )
            && eq_opt_u32(
                &self.pol_max_comms_input.text,
                pol.max_ongoing_communications,
            )
            && eq_opt_u32(&self.pol_max_offers_input.text, pol.max_offers)
            && eq_u32(&self.pol_style_limit_input.text, pol.style_example_limit)
            && eq_u32(
                &self.pol_max_example_chars_input.text,
                pol.max_example_chars as u32,
            )
            && eq_u32(
                &self.pol_quota_stale_hours_input.text,
                pol.quota_stale_hours,
            )
    }

    fn sync_quota_inputs_from_state(&mut self) {
        if let Some(st) = self.proposal_sync_states.get(&Platform::Mostaql) {
            self.quota_available_bids_input =
                TextEdit::new(st.available_bids.map(|v| v.to_string()).unwrap_or_default());
            self.quota_active_projects_input = TextEdit::new(
                st.active_projects_count
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
            );
        }
    }

    fn build_next_scoring_models(&self) -> Result<(FreelancerProfile, ApplyPolicy), String> {
        let min_budget = parse_opt_f64(&self.fp_min_budget_input.text, "Minimum budget")?;
        let max_budget = parse_opt_f64(&self.fp_max_budget_input.text, "Maximum budget")?;
        if let (Some(lo), Some(hi)) = (min_budget, max_budget)
            && lo > hi
        {
            return Err("Minimum budget cannot exceed maximum budget.".into());
        }
        let min_delivery_days =
            parse_opt_u32(&self.fp_min_days_input.text, "Minimum delivery days")?;
        let max_delivery_days =
            parse_opt_u32(&self.fp_max_days_input.text, "Maximum delivery days")?;
        if let (Some(lo), Some(hi)) = (min_delivery_days, max_delivery_days)
            && lo > hi
        {
            return Err("Minimum delivery days cannot exceed maximum delivery days.".into());
        }

        let min_llm_score =
            parse_req_u8_pct(&self.pol_min_score_input.text, "Minimum score to apply")?;
        let draft_threshold = parse_req_u8_pct(
            &self.pol_draft_threshold_input.text,
            "Minimum score to draft",
        )?;
        let high_score_threshold =
            parse_req_u8_pct(&self.pol_high_threshold_input.text, "High band minimum")?;
        let mid_score_threshold =
            parse_req_u8_pct(&self.pol_mid_threshold_input.text, "Mid band minimum")?;
        if mid_score_threshold > high_score_threshold {
            return Err("Mid band minimum cannot exceed High band minimum.".into());
        }
        let weight_client_trust = parse_req_u8_pct(
            &self.pol_weight_client_trust_input.text,
            "Client trust weight",
        )?;
        let weight_fit = parse_req_u8_pct(&self.pol_weight_fit_input.text, "Fit weight")?;
        let weight_budget = parse_req_u8_pct(&self.pol_weight_budget_input.text, "Budget weight")?;
        let min_hiring_rate = self
            .pol_min_hiring_rate_input
            .text
            .trim()
            .parse::<f64>()
            .map_err(|_| "Minimum hiring rate must be between 0 and 100.".to_string())?;
        if !min_hiring_rate.is_finite() || !(0.0..=100.0).contains(&min_hiring_rate) {
            return Err("Minimum hiring rate must be between 0 and 100.".into());
        }
        let min_account_age_days =
            parse_req_u32(&self.pol_min_age_days_input.text, "Minimum account age")?;
        let daily_cap_cairo = parse_req_u32(&self.pol_daily_cap_input.text, "Daily action limit")?;
        let cooldown_base_secs = parse_req_u32(
            &self.pol_cooldown_secs_input.text,
            "Cooldown between actions",
        )?;
        let credit_floor =
            parse_req_u32(&self.pol_credit_floor_input.text, "Minimum bids remaining")?;
        let active_project_limit =
            parse_req_u32(&self.pol_active_limit_input.text, "Maximum active projects")?.max(1);
        let max_open_projects = parse_opt_u32(&self.pol_max_open_input.text, "Max open projects")?;
        let max_in_progress_projects = parse_opt_u32(
            &self.pol_max_in_progress_input.text,
            "Max in-progress projects",
        )?;
        let max_ongoing_communications =
            parse_opt_u32(&self.pol_max_comms_input.text, "Max ongoing conversations")?;
        let max_offers = parse_opt_u32(&self.pol_max_offers_input.text, "Max existing offers")?;
        let style_example_limit =
            parse_req_u32(&self.pol_style_limit_input.text, "Past proposal examples")?.clamp(1, 10);
        let max_example_chars = parse_req_u32(
            &self.pol_max_example_chars_input.text,
            "Max style example characters",
        )?;
        if !(500..=20_000).contains(&max_example_chars) {
            return Err("Max style example characters must be between 500 and 20000.".to_string());
        }
        let quota_stale_hours = parse_req_u32(
            &self.pol_quota_stale_hours_input.text,
            "Mark quota outdated after",
        )?;

        let mut next_fp = self.freelancer_profile.clone();
        next_fp.min_budget = min_budget;
        next_fp.max_budget = max_budget;
        next_fp.min_delivery_days = min_delivery_days;
        next_fp.max_delivery_days = max_delivery_days;
        next_fp.target_skills = parse_csv_list(&self.fp_target_skills_input.text);
        next_fp.preferred_languages = parse_csv_list(&self.fp_preferred_langs_input.text);
        next_fp.hard_exclusions = parse_csv_list(&self.fp_hard_exclusions_input.text);
        next_fp.khamsat_categories = parse_csv_list(&self.fp_khamsat_cats_input.text);
        next_fp.available = self.fp_available;

        let mut next_pol = self.apply_policy.clone();
        next_pol.min_llm_score = min_llm_score;
        next_pol.draft_threshold = draft_threshold;
        next_pol.high_score_threshold = high_score_threshold;
        next_pol.mid_score_threshold = mid_score_threshold;
        next_pol.weight_client_trust = weight_client_trust;
        next_pol.weight_fit = weight_fit;
        next_pol.weight_budget = weight_budget;
        next_pol.min_hiring_rate = min_hiring_rate;
        next_pol.min_account_age_days = min_account_age_days;
        next_pol.daily_cap_cairo = daily_cap_cairo;
        next_pol.cooldown_base_secs = cooldown_base_secs;
        next_pol.credit_floor = credit_floor;
        next_pol.active_project_limit = active_project_limit;
        next_pol.max_open_projects = max_open_projects;
        next_pol.max_in_progress_projects = max_in_progress_projects;
        next_pol.max_ongoing_communications = max_ongoing_communications;
        next_pol.max_offers = max_offers;
        next_pol.allow_new_client_metrics = self.pol_allow_new_client;
        next_pol.allow_missing_client_metrics = self.pol_allow_missing_client;
        next_pol.allow_missing_budget = self.pol_allow_missing_budget;
        next_pol.enforce_account_guardrails = self.pol_enforce_account_guardrails;
        next_pol.system_prompt_id = self.pol_system_prompt_id;
        next_pol.style_example_limit = style_example_limit;
        next_pol.max_example_chars = max_example_chars as usize;
        next_pol.quota_stale_hours = quota_stale_hours;

        Ok((next_fp, next_pol))
    }

    /// Saves scoring policy and freelancer hard gates immediately with sequence-guarded revert.
    /// During transient typing (`toast_on_error = false`), invalid intermediate text leaves the
    /// saved models untouched without nagging. On submit, toggle, select, or leave
    /// (`toast_on_error = true`), invalid input or store failures revert inputs and toast.
    pub fn save_scoring_policy_instant(&mut self, toast_on_error: bool) {
        self.scoring_save_seq = self.scoring_save_seq.wrapping_add(1);
        let seq = self.scoring_save_seq;
        let (mut next_fp, mut next_pol) = match self.build_next_scoring_models() {
            Ok(pair) => pair,
            Err(err) => {
                if toast_on_error {
                    self.sync_scoring_inputs_from_models();
                    self.push_toast(err, None);
                }
                return;
            }
        };

        let fp_changed = next_fp != self.freelancer_profile;
        let pol_changed = next_pol != self.apply_policy;
        if !fp_changed && !pol_changed {
            if toast_on_error {
                self.sync_scoring_inputs_from_models();
            }
            return;
        }

        let now = self
            .engine
            .as_ref()
            .map(|e| e.now_utc())
            .unwrap_or_else(Utc::now);

        if let Some(engine) = &self.engine {
            if fp_changed {
                match engine.store.save_freelancer_profile(&next_fp, now) {
                    Ok(saved_fp) => {
                        if self.scoring_save_seq == seq {
                            self.freelancer_profile = saved_fp;
                        }
                    }
                    Err(err) => {
                        if self.scoring_save_seq == seq {
                            self.sync_scoring_inputs_from_models();
                            self.push_toast(format!("Failed to save job preferences: {err}"), None);
                        }
                        return;
                    }
                }
            }
            if pol_changed {
                match engine.store.save_apply_policy(&next_pol, now) {
                    Ok(saved_pol) => {
                        if self.scoring_save_seq == seq {
                            self.apply_policy = saved_pol;
                        }
                    }
                    Err(err) => {
                        if self.scoring_save_seq == seq {
                            self.sync_scoring_inputs_from_models();
                            self.push_toast(format!("Failed to save scoring policy: {err}"), None);
                        }
                        return;
                    }
                }
            }
        } else if self.scoring_save_seq == seq {
            if fp_changed {
                next_fp.profile_version += 1;
                next_fp.updated_at = truncate_utc_secs(now);
                self.freelancer_profile = next_fp;
            }
            if pol_changed {
                next_pol.rules_version += 1;
                next_pol.updated_at = truncate_utc_secs(now);
                self.apply_policy = next_pol;
            }
        }

        if self.scoring_save_seq == seq {
            self.recompute_visible_scores_for_policy(now);
            if toast_on_error {
                self.sync_scoring_inputs_from_models();
            }
        }
    }

    /// Re-applies updated band thresholds and sub-score weights to cached decisions so the Inbox
    /// updates immediately without requiring any API call (`#92`).
    pub(crate) fn recompute_visible_scores_for_policy(&mut self, now: chrono::DateTime<Utc>) {
        let weights = self.apply_policy.score_weights();
        // Hydrate full job records when backed by SQLite so static scoring and content hashes use
        // real descriptions, skills, and client metrics rather than lightweight list rows (#148).
        let full_jobs: Vec<radar_core::DesktopJob> = if let Some(engine) = &self.engine {
            let ids: Vec<i64> = self.jobs.iter().map(|j| j.id).collect();
            let by_id = engine.store.get_jobs_by_ids(&ids).unwrap_or_default();
            self.jobs
                .iter()
                .map(|j| by_id.get(&j.id).cloned().unwrap_or_else(|| j.clone()))
                .collect()
        } else {
            self.jobs.clone()
        };
        for job in &full_jobs {
            if let Some(existing) = self.apply_decisions.get_mut(&job.id)
                && existing.llm_refined
                && let Some(ref sub) = existing.sub_scores
            {
                let sc = compute_weighted_score(sub, weights);
                existing.score = Some(sc);
                existing.score_tier = Some(self.apply_policy.classify_tier(sc));
                existing.decision = self
                    .apply_policy
                    .derive_decision(existing.stage1_passed, sc);
                if let Some(ref base_sub) = existing.baseline_sub_scores {
                    let bsc = compute_weighted_score(base_sub, weights);
                    existing.baseline_score = Some(bsc);
                    existing.baseline_score_tier = Some(self.apply_policy.classify_tier(bsc));
                    existing.baseline_decision = Some(
                        self.apply_policy
                            .derive_decision(existing.stage1_passed, bsc),
                    );
                }
                if let Some(engine) = &self.engine {
                    let _ = engine.store.upsert_apply_decision(existing);
                }
                continue;
            }
            let metrics = job
                .job
                .client_metrics_json
                .as_deref()
                .and_then(ClientMetrics::from_json_str);
            let s1 = radar_core::evaluate_stage1_gates(
                &job.job,
                metrics.as_ref(),
                &self.freelancer_profile,
                &self.apply_policy,
                &radar_core::Stage1Context {
                    now,
                    platform_enabled: self.is_platform_enabled(job.job.platform),
                    sync_state: None,
                    cairo_day_actions_count: 0,
                    last_action_at: None,
                    enforce_account_guardrails: false,
                },
            );
            let static_out = score_job_static(
                &job.job,
                metrics.as_ref(),
                &self.freelancer_profile,
                &self.apply_policy,
                self.prefill_settings,
                Some(&s1),
                now,
            );
            let hash =
                radar_core::compute_job_content_hash(&job.job, metrics.as_ref(), job.detail_status);
            let rec = ApplyDecisionRecord {
                id: self
                    .apply_decisions
                    .get(&job.id)
                    .map(|d| d.id)
                    .unwrap_or(job.id),
                job_id: job.id,
                rules_version: self.apply_policy.rules_version,
                profile_version: self.freelancer_profile.profile_version,
                stage1_passed: s1.passed,
                gate_failures: s1.failures,
                score: Some(static_out.score),
                sub_scores: Some(static_out.sub_scores),
                score_tier: Some(static_out.tier),
                decision: static_out.decision,
                rationale: Some(static_out.rationale),
                top_reasons: static_out.top_reasons,
                risk_flags: static_out.risk_flags,
                suggested_bid: static_out.suggested_bid,
                suggested_days: static_out.suggested_days,
                model_name: None,
                job_content_hash: Some(hash),
                thinking_level: None,
                llm_refined: false,
                baseline_score: None,
                baseline_sub_scores: None,
                baseline_score_tier: None,
                baseline_decision: None,
                refinement_mode: None,
                evaluated_at: truncate_utc_secs(now),
            };
            if let Some(engine) = &self.engine {
                let _ = engine.store.upsert_apply_decision(&rec);
            }
            self.apply_decisions.insert(job.id, rec);
        }
        if self.engine.is_some()
            && self.sidebar_view == SidebarView::Inbox
            && (self.inbox_quality_filter != crate::ui::state::QualityTierFilter::All
                || self.inbox_sort_order != crate::ui::state::InboxSortOrder::Newest)
        {
            self.reload_current_jobs_page();
        }
    }

    pub fn flush_scoring_policy_on_leave(&mut self) {
        if !self.scoring_inputs_match_models() {
            self.save_scoring_policy_instant(true);
        }
    }

    fn apply_workflow_pause_flags(
        &mut self,
        pause_job_scoring: bool,
        pause_draft_regeneration: bool,
        pause_prefill_handoff: bool,
        pause_auto_apply_on_arrival: bool,
        reason: Option<&str>,
        toast: &'static str,
    ) {
        let now = self
            .engine
            .as_ref()
            .map(|e| e.now_utc())
            .unwrap_or_else(Utc::now);
        let any_paused = pause_job_scoring
            || pause_draft_regeneration
            || pause_prefill_handoff
            || pause_auto_apply_on_arrival;
        let effective_reason = any_paused.then_some(reason).flatten();
        if let Some(engine) = &self.engine {
            match engine.store.set_apply_policy_pause_flags(
                pause_job_scoring,
                pause_draft_regeneration,
                pause_prefill_handoff,
                pause_auto_apply_on_arrival,
                effective_reason,
                now,
            ) {
                Ok(pol) => self.apply_policy = pol,
                Err(err) => {
                    self.push_toast(format!("Failed to update pause state: {err}"), None);
                    return;
                }
            }
        } else {
            self.apply_policy.pause_job_scoring = pause_job_scoring;
            self.apply_policy.pause_draft_regeneration = pause_draft_regeneration;
            self.apply_policy.pause_prefill_handoff = pause_prefill_handoff;
            self.apply_policy.pause_auto_apply_on_arrival = pause_auto_apply_on_arrival;
            self.apply_policy.pause_reason = effective_reason.map(ToOwned::to_owned);
        }
        if let Some(h) = &self.auto_apply_handle {
            h.notify_policy_changed();
        }
        self.push_toast(toast, None);
    }

    pub fn toggle_pause_job_scoring(&mut self) {
        let next = !self.apply_policy.pause_job_scoring;
        self.apply_workflow_pause_flags(
            next,
            self.apply_policy.pause_draft_regeneration,
            self.apply_policy.pause_prefill_handoff,
            self.apply_policy.pause_auto_apply_on_arrival,
            next.then_some("Paused in Settings -> Guardrails"),
            if next {
                "Job scoring paused"
            } else {
                "Job scoring resumed"
            },
        );
    }

    pub fn toggle_pause_draft_regeneration(&mut self) {
        let next = !self.apply_policy.pause_draft_regeneration;
        self.apply_workflow_pause_flags(
            self.apply_policy.pause_job_scoring,
            next,
            self.apply_policy.pause_prefill_handoff,
            self.apply_policy.pause_auto_apply_on_arrival,
            next.then_some("Paused in Settings -> Guardrails"),
            if next {
                "Draft regeneration paused"
            } else {
                "Draft regeneration resumed"
            },
        );
    }

    pub fn toggle_pause_prefill_handoff(&mut self) {
        let next = !self.apply_policy.pause_prefill_handoff;
        self.apply_workflow_pause_flags(
            self.apply_policy.pause_job_scoring,
            self.apply_policy.pause_draft_regeneration,
            next,
            self.apply_policy.pause_auto_apply_on_arrival,
            next.then_some("Paused in Settings -> Guardrails"),
            if next {
                "Prefill handoff paused"
            } else {
                "Prefill handoff resumed"
            },
        );
    }

    pub fn toggle_pause_auto_apply_on_arrival(&mut self) {
        let next = !self.apply_policy.pause_auto_apply_on_arrival;
        self.apply_workflow_pause_flags(
            self.apply_policy.pause_job_scoring,
            self.apply_policy.pause_draft_regeneration,
            self.apply_policy.pause_prefill_handoff,
            next,
            next.then_some("Paused in Settings -> Guardrails"),
            if next {
                "Auto-apply on arrival paused"
            } else {
                "Auto-apply on arrival resumed"
            },
        );
    }

    /// Silently persists valid Mostaql manual quota overrides as the user types.
    pub fn auto_save_manual_quota_override(&mut self) {
        let Ok(avail) = parse_opt_u32(&self.quota_available_bids_input.text, "Available bids")
        else {
            return;
        };
        let Ok(active) = parse_opt_u32(&self.quota_active_projects_input.text, "Active projects")
        else {
            return;
        };
        if avail.is_none() && active.is_none() {
            return;
        }
        let cur = self.proposal_sync_states.get(&Platform::Mostaql);
        let avail_same = avail.is_none() || cur.and_then(|st| st.available_bids) == avail;
        let active_same = active.is_none() || cur.and_then(|st| st.active_projects_count) == active;
        if avail_same && active_same {
            return;
        }
        let now = self
            .engine
            .as_ref()
            .map(|e| e.now_utc())
            .unwrap_or_else(Utc::now);
        if let Some(engine) = &self.engine {
            if let Ok(st) =
                engine
                    .store
                    .set_manual_account_quota(Platform::Mostaql, avail, active, now)
            {
                self.proposal_sync_states.insert(Platform::Mostaql, st);
            }
        } else {
            let entry = self
                .proposal_sync_states
                .entry(Platform::Mostaql)
                .or_insert_with(|| radar_core::ProposalSyncState::not_connected(Platform::Mostaql));
            if let Some(v) = avail {
                entry.available_bids = Some(v);
            }
            if let Some(v) = active {
                entry.active_projects_count = Some(v);
                entry.active_projects_is_manual = true;
            }
            entry.quota_fetched_at = Some(truncate_utc_secs(now));
            entry.quota_warning = None;
        }
    }

    /// Manually updates Mostaql available bids and active project count on `#13` `proposal_sync_state`.
    pub fn save_manual_quota_override(&mut self) {
        let avail = match parse_opt_u32(&self.quota_available_bids_input.text, "Available bids") {
            Ok(v) => v,
            Err(err) => {
                self.push_toast(err, None);
                return;
            }
        };
        let active = match parse_opt_u32(&self.quota_active_projects_input.text, "Active projects")
        {
            Ok(v) => v,
            Err(err) => {
                self.push_toast(err, None);
                return;
            }
        };
        if avail.is_none() && active.is_none() {
            self.push_toast("Enter available bids or active projects to update.", None);
            return;
        }
        let now = self
            .engine
            .as_ref()
            .map(|e| e.now_utc())
            .unwrap_or_else(Utc::now);
        if let Some(engine) = &self.engine {
            match engine
                .store
                .set_manual_account_quota(Platform::Mostaql, avail, active, now)
            {
                Ok(st) => {
                    self.proposal_sync_states.insert(Platform::Mostaql, st);
                }
                Err(err) => {
                    self.push_toast(format!("Failed to update quota: {err}"), None);
                    return;
                }
            }
        } else {
            let entry = self
                .proposal_sync_states
                .entry(Platform::Mostaql)
                .or_insert_with(|| radar_core::ProposalSyncState::not_connected(Platform::Mostaql));
            if let Some(v) = avail {
                entry.available_bids = Some(v);
            }
            if let Some(v) = active {
                entry.active_projects_count = Some(v);
                entry.active_projects_is_manual = true;
            }
            entry.quota_fetched_at = Some(truncate_utc_secs(now));
            entry.quota_warning = None;
        }
        self.sync_quota_inputs_from_state();
        self.push_toast("Mostaql account quota updated", None);
    }

    // --- Applications -> Drafts inline editor, linter, regenerate, & prefill handoff ---

    pub fn select_draft_in_applications(&mut self, draft_id: i64) {
        self.selected_draft_id = Some(draft_id);
        self.sync_draft_editor_for_selection();
    }

    fn sync_draft_editor_for_selection(&mut self) {
        let Some(did) = self.selected_draft_id else {
            self.draft_editor_id = None;
            self.draft_editor_body = TextEdit::new("");
            return;
        };
        if self.draft_editor_id == Some(did) {
            return;
        }
        if let Some(d) = self.all_drafts.iter().find(|d| d.id == did) {
            self.draft_editor_id = Some(did);
            self.draft_editor_body = TextEdit::new(&d.draft_text);
        }
    }

    /// Saves manual inline edits from Applications -> Drafts, setting `user_edited = true`
    /// and re-running the deterministic proposal linter.
    pub fn save_selected_draft_inline_edit(&mut self) {
        let Some(did) = self.draft_editor_id.or(self.selected_draft_id) else {
            return;
        };
        let new_text = self.draft_editor_body.text.clone();
        let linter_min = self.tuning.proposal_linter_min_chars as usize;
        let flags: Vec<String> = lint_proposal_draft_with_min_chars(&new_text, linter_min)
            .into_iter()
            .map(|f| f.as_str().to_string())
            .collect();
        let now = self
            .engine
            .as_ref()
            .map(|e| e.now_utc())
            .unwrap_or_else(Utc::now);

        let Some(updated) = self.all_drafts.iter_mut().find(|d| d.id == did).map(|d| {
            d.draft_text = new_text;
            d.user_edited = true;
            d.linter_flags = flags;
            d.updated_at = truncate_utc_secs(now);
            d.clone()
        }) else {
            return;
        };

        if let Some(engine) = &self.engine
            && let Err(err) = engine.store.update_draft(&updated)
        {
            self.push_toast(format!("Failed to save draft edit: {err}"), None);
            return;
        }
        self.push_toast("Draft saved (marked as edited)", None);
    }

    /// Triggers regeneration for `draft_id`, opening overwrite confirmation when `user_edited` is true.
    pub fn request_regenerate_draft(&mut self, draft_id: i64) {
        let Some(draft) = self.all_drafts.iter().find(|d| d.id == draft_id).cloned() else {
            return;
        };
        if draft.user_edited {
            self.draft_regenerate_confirm = Some(draft_id);
            return;
        }
        self.execute_regenerate_draft(draft_id, false);
    }

    pub fn confirm_regenerate_draft_overwrite(&mut self) {
        if let Some(draft_id) = self.draft_regenerate_confirm.take() {
            self.execute_regenerate_draft(draft_id, true);
        }
    }

    fn execute_regenerate_draft(&mut self, draft_id: i64, allow_overwrite_user_edited: bool) {
        if self.apply_policy.pause_draft_regeneration {
            let reason = self
                .apply_policy
                .pause_reason
                .as_deref()
                .unwrap_or("Draft regeneration is paused in Settings -> Guardrails.");
            self.push_toast(format!("Draft regeneration paused: {reason}"), None);
            return;
        }
        let Some(draft) = self.all_drafts.iter().find(|d| d.id == draft_id).cloned() else {
            return;
        };
        let Some(job_id) = draft.job_id else {
            self.push_toast("Cannot regenerate: draft is not linked to a job.", None);
            return;
        };
        let Some(job) = self.resolve_full_job(job_id) else {
            self.push_toast("Linked job not found in local archive.", None);
            return;
        };

        let (Some(engine), Some(handle), Some(http)) = (
            self.engine.clone(),
            self.tokio_handle.clone(),
            self.ai_http_transport.clone(),
        ) else {
            // Headless/demo mode deterministic fallback regeneration.
            let now = truncate_utc_secs(Utc::now());
            let regenerated_body = format!(
                "I reviewed \"{}\" carefully and can deliver a clean, well-tested implementation matching your requirements and timeline.",
                job.job.title
            );
            let linter_min = self.tuning.proposal_linter_min_chars as usize;
            let flags: Vec<String> =
                lint_proposal_draft_with_min_chars(&regenerated_body, linter_min)
                    .into_iter()
                    .map(|f| f.as_str().to_string())
                    .collect();
            if let Some(d) = self.all_drafts.iter_mut().find(|d| d.id == draft_id) {
                d.draft_text = regenerated_body.clone();
                d.user_edited = false;
                d.linter_flags = flags;
                d.updated_at = now;
            }
            if self.draft_editor_id == Some(draft_id) {
                self.draft_editor_body = TextEdit::new(&regenerated_body);
            }
            self.push_toast("Draft regenerated", None);
            return;
        };

        let api_key = match self
            .secrets
            .read_secret(crate::secrets::GEMINI_API_KEY_SLOT)
        {
            Ok(Some(k)) if !k.trim().is_empty() => k,
            _ => {
                self.push_toast(
                    "Add a Gemini API key in Settings -> Providers to regenerate drafts.",
                    None,
                );
                return;
            }
        };
        let base_url = self.ai_settings.gemini_base_url.clone();

        self.scoring_in_flight_jobs.insert(job_id);
        let slot = self.scoring_async_results.clone();
        let decision = self.apply_decisions.get(&job_id).cloned();
        let metrics = job
            .job
            .client_metrics_json
            .as_deref()
            .and_then(ClientMetrics::from_json_str);
        self.push_toast("Regenerating draft…", None);
        handle.spawn(async move {
            let llm = GeminiLlmClient::new(http.as_ref(), api_key).with_base_url(base_url);
            let clock = engine.clock();
            let res = draft_proposal_for_job(
                &engine.store,
                clock.as_ref(),
                &llm,
                &job,
                metrics.as_ref(),
                decision.as_ref(),
                Some(draft_id),
                allow_overwrite_user_edited,
            )
            .await;
            if let Ok(mut q) = slot.lock() {
                q.push(ScoringAsyncResult::Regenerated {
                    draft_id,
                    job_id,
                    result: res,
                });
            }
            engine.notify_ui();
        });
    }

    /// Triggers Stage 1 + deterministic static scoring + optional Stage 2a refinement (gated on
    /// `ai_settings.scoring.enabled` and `gemini_privacy_confirmed`) for a selected Inbox job.
    pub fn score_job_now(&mut self, job_id: i64) {
        if self.resolve_full_job(job_id).is_none() {
            return;
        }
        if self.scoring_in_flight_jobs.contains(&job_id) {
            return;
        }
        if self.engine.is_some()
            && self.ai_settings.scoring.enabled
            && self.ai_settings.scoring.mode.uses_gemini_api()
            && !self.ai_settings.gemini_privacy_confirmed
        {
            self.pending_gemini_privacy_action = Some(
                crate::ui::state::PendingGeminiPrivacyAction::ScoreJob(job_id),
            );
            self.gemini_privacy_dialog_open = true;
            return;
        }
        self.start_score_job_now(job_id);
    }

    pub(crate) fn start_score_job_now(&mut self, job_id: i64) {
        let Some(job) = self.resolve_full_job(job_id) else {
            return;
        };
        if self.scoring_in_flight_jobs.contains(&job_id) {
            return;
        }
        let (Some(engine), Some(handle), Some(http)) = (
            self.engine.clone(),
            self.tokio_handle.clone(),
            self.ai_http_transport.clone(),
        ) else {
            // Headless/demo mode: run Stage 1 + deterministic static scoring in-memory.
            let now = Utc::now();
            let metrics = job
                .job
                .client_metrics_json
                .as_deref()
                .and_then(ClientMetrics::from_json_str);
            let s1 = radar_core::evaluate_stage1_gates(
                &job.job,
                metrics.as_ref(),
                &self.freelancer_profile,
                &self.apply_policy,
                &radar_core::Stage1Context {
                    now,
                    platform_enabled: self.is_platform_enabled(job.job.platform),
                    sync_state: self.proposal_sync_states.get(&job.job.platform),
                    cairo_day_actions_count: 0,
                    last_action_at: None,
                    enforce_account_guardrails: self.apply_policy.enforce_account_guardrails,
                },
            );
            let static_out = score_job_static(
                &job.job,
                metrics.as_ref(),
                &self.freelancer_profile,
                &self.apply_policy,
                self.prefill_settings,
                Some(&s1),
                now,
            );
            let job_content_hash =
                radar_core::compute_job_content_hash(&job.job, metrics.as_ref(), job.detail_status);
            let rec = ApplyDecisionRecord {
                id: job_id,
                job_id,
                rules_version: self.apply_policy.rules_version,
                profile_version: self.freelancer_profile.profile_version,
                stage1_passed: s1.passed,
                gate_failures: s1.failures,
                score: Some(static_out.score),
                sub_scores: Some(static_out.sub_scores),
                score_tier: Some(static_out.tier),
                decision: static_out.decision,
                rationale: Some(static_out.rationale),
                top_reasons: static_out.top_reasons,
                risk_flags: static_out.risk_flags,
                suggested_bid: static_out.suggested_bid,
                suggested_days: static_out.suggested_days,
                model_name: None,
                job_content_hash: Some(job_content_hash),
                thinking_level: None,
                llm_refined: false,
                baseline_score: None,
                baseline_sub_scores: None,
                baseline_score_tier: None,
                baseline_decision: None,
                refinement_mode: None,
                evaluated_at: truncate_utc_secs(now),
            };
            self.apply_decisions.insert(job_id, rec);
            self.push_toast(
                format!(
                    "Scored {}/100 ({} · Static)",
                    static_out.score,
                    static_out.tier.display_name()
                ),
                None,
            );
            return;
        };

        let scoring_enabled = self.ai_settings.scoring.enabled;
        let scoring_uses_gemini = self.ai_settings.scoring.mode.uses_gemini_api();
        let privacy_confirmed = self.ai_settings.gemini_privacy_confirmed;
        let api_key = if scoring_enabled && scoring_uses_gemini && privacy_confirmed {
            self.secrets
                .read_secret(crate::secrets::GEMINI_API_KEY_SLOT)
                .ok()
                .flatten()
                .filter(|k| !k.trim().is_empty())
        } else {
            None
        };
        let bridge_server = if scoring_enabled && !scoring_uses_gemini {
            self.bridge_server.clone()
        } else {
            None
        };
        let bridge_dispatch = if scoring_enabled && !scoring_uses_gemini {
            self.bridge_dispatch.clone()
        } else {
            None
        };
        let form_limits_cache = self.form_limits_cache.clone();
        let gemini_timeout = std::time::Duration::from_secs(self.tuning.gemini_http_timeout_secs);
        let enforce_guardrails = self.apply_policy.enforce_account_guardrails;
        let auth_fetch = self.auth_fetch_port.clone();

        self.scoring_in_flight_jobs.insert(job_id);
        let slot = self.scoring_async_results.clone();
        self.push_toast("Scoring job…", None);
        handle.spawn(async move {
            let clock = engine.clock();
            let sink = engine.sink();
            let profile_parser = radar_core::client_profile_parser_for(job.job.platform);
            let providers = ScoringRefinementProviders {
                gemini_api_key: api_key.as_deref(),
                llm: None,
                bridge_server: bridge_server.as_ref(),
                bridge_dispatch: bridge_dispatch.as_deref(),
                form_limits_cache: Some(&form_limits_cache),
                gemini_timeout: Some(gemini_timeout),
            };
            let res = evaluate_and_draft_job(
                &engine.store,
                clock.as_ref(),
                http.as_ref(),
                auth_fetch.as_deref(),
                profile_parser,
                providers,
                sink.as_ref(),
                &job,
                enforce_guardrails,
                true,
                false,
            )
            .await;
            if let Ok(mut q) = slot.lock() {
                q.push(ScoringAsyncResult::Evaluated {
                    job_id,
                    result: Box::new(res),
                });
            }
            engine.notify_ui();
        });
    }

    /// Dispatches a queued/saved draft from Applications -> Drafts to `#14`'s companion extension
    /// for prefill-only browser handoff via `#19`/`#32` (`compute_prefill_numbers`, `prefill_capability`,
    /// `PrefillTransportPort`).
    pub fn prefill_draft_in_browser(&mut self, draft_id: i64) {
        if self.apply_policy.pause_prefill_handoff {
            let reason = self
                .apply_policy
                .pause_reason
                .as_deref()
                .unwrap_or("Prefill handoff is paused in Settings -> Guardrails.");
            self.push_toast(format!("Prefill paused: {reason}"), None);
            return;
        }
        let Some(draft) = self.all_drafts.iter().find(|d| d.id == draft_id).cloned() else {
            return;
        };
        let Some(job) = draft.job_id.and_then(|jid| self.resolve_full_job(jid)) else {
            self.push_toast("Draft has no linked job URL to prefill.", None);
            return;
        };
        if draft.draft_text.trim().is_empty() {
            self.push_toast("Draft body is empty.", None);
            return;
        }

        let now = self
            .engine
            .as_ref()
            .map(|e| e.now_utc())
            .unwrap_or_else(Utc::now);
        let request_id = generate_uuid_v4();
        let resolved = self.resolve_apply_settings_for_job(&job);
        let historical_stats = self.historical_duration_stats_for_job(&job.job);
        let saved_ai_estimate = self.job_estimates.get(&job.id);
        let estimate_input = radar_core::DeliveryEstimateInput {
            pricing: resolved.pricing_config(),
            form_limits: self.form_limits_for_job(&job.job),
            historical_stats: historical_stats.as_ref(),
            saved_ai_estimate,
        };
        let mut req = match PrefillRequest::build_with_estimate(
            &job.job,
            &draft.draft_text,
            &estimate_input,
            now,
            request_id.clone(),
        ) {
            Ok(r) => r,
            Err(err) => {
                self.push_toast(err.to_string(), None);
                return;
            }
        };

        // Respect validated draft-level suggested bid/days if set.
        if let Some(bid) = draft.suggested_bid.filter(|v| v.is_finite() && *v > 0.0) {
            req.amount = Some(bid);
        }
        if let Some(days) = draft.suggested_days.filter(|d| *d > 0) {
            req.delivery_days = Some(days);
        }

        let expires_at = truncate_utc_secs(now) + Duration::seconds(PREFILL_TTL_SECS);
        if let Some(d) = self.all_drafts.iter_mut().find(|d| d.id == draft_id) {
            d.request_id = Some(request_id.clone());
            d.expires_at = Some(expires_at);
            d.status = DraftStatus::Queued;
            d.updated_at = truncate_utc_secs(now);
            let clone = d.clone();
            if let Some(engine) = &self.engine {
                let _ = engine.store.update_draft(&clone);
            }
        }

        self.dispatch_prefill_request(
            req,
            Some(job.id),
            Some(draft_id),
            true,
            "Sending draft to browser for prefill…",
            None,
        );
    }

    pub fn drain_scoring_async_results(&mut self) -> bool {
        let batch: Vec<ScoringAsyncResult> = self
            .scoring_async_results
            .lock()
            .ok()
            .map(|mut q| std::mem::take(&mut *q))
            .unwrap_or_default();
        if batch.is_empty() {
            return false;
        }
        let mut reload_scoring = false;
        for item in batch {
            match item {
                ScoringAsyncResult::Evaluated { job_id, result } => {
                    self.scoring_in_flight_jobs.remove(&job_id);
                    match *result {
                        Ok(outcome) => {
                            let prov = outcome.decision.provenance().display_name();
                            let tier_str = outcome
                                .decision
                                .effective_tier(&self.apply_policy)
                                .map(|t| t.display_name())
                                .unwrap_or_else(|| outcome.decision.decision.display_name());
                            let base_label = outcome
                                .decision
                                .score
                                .map(|sc| format!("Scored {sc}/100 ({tier_str} · {prov})"))
                                .unwrap_or_else(|| {
                                    format!("Stage 1: {}", outcome.decision.decision.display_name())
                                });
                            let label = match outcome.fallback_reason {
                                Some(reason) => {
                                    format!("{base_label} · fallback ({reason})")
                                }
                                None => base_label,
                            };
                            self.apply_decisions.insert(job_id, outcome.decision);
                            if let Some(d) = outcome.draft {
                                if let Some(existing) =
                                    self.all_drafts.iter_mut().find(|x| x.id == d.id)
                                {
                                    *existing = d;
                                } else {
                                    self.all_drafts.insert(0, d);
                                }
                            }
                            reload_scoring = true;
                            self.push_toast(label, None);
                        }
                        Err(err) => {
                            reload_scoring = true;
                            self.push_toast_item(ToastItem {
                                message: format!("Scoring failed: {err}"),
                                undo_job_id: None,
                                undo_proposal_id: None,
                                persistent: false,
                                copy_and_open: None,
                                open_templates_tab: false,
                                coverage_warning_platform: None,
                                open_composer_for_job: None,
                            });
                        }
                    }
                }
                ScoringAsyncResult::Regenerated {
                    draft_id,
                    job_id,
                    result,
                } => {
                    self.scoring_in_flight_jobs.remove(&job_id);
                    match result {
                        Ok(DraftSaveOutcome::Saved(saved)) => {
                            let saved = *saved;
                            let new_text = saved.draft_text.clone();
                            if let Some(existing) =
                                self.all_drafts.iter_mut().find(|d| d.id == saved.id)
                            {
                                *existing = saved;
                            } else {
                                self.all_drafts.insert(0, saved);
                            }
                            if self.draft_editor_id == Some(draft_id) {
                                self.draft_editor_body = TextEdit::new(&new_text);
                            }
                            reload_scoring = true;
                            self.push_toast("Draft regenerated", None);
                        }
                        Ok(DraftSaveOutcome::BlockedByUserEdit { existing_draft_id }) => {
                            self.draft_regenerate_confirm = Some(existing_draft_id);
                        }
                        Err(err) => {
                            self.push_toast(format!("Regenerate failed: {err}"), None);
                        }
                    }
                }
            }
        }
        if reload_scoring {
            self.reload_scoring_from_store();
        }
        true
    }

    /// Formats a linter flag code string into a human-friendly badge label.
    pub fn format_linter_flag_label(code: &str) -> String {
        code.parse::<LinterFlag>()
            .map(|f| f.display_label().to_string())
            .unwrap_or_else(|_| code.replace('_', " "))
    }

    /// Seeds realistic `#23` client metrics, Stage 2a decisions, flagged/ranked drafts, and
    /// audit log entries into `AppState` for headless UI verification scenes.
    pub(crate) fn seed_scoring_demo_data(&mut self) {
        let now = truncate_utc_secs(Utc::now());

        // Enrich Mostaql job #1 with full 5-field client card metrics (including NotCalculated on job #4).
        if let Some(j1) = self.jobs.iter_mut().find(|j| j.id == 1)
            && j1.job.client_metrics_json.is_none()
        {
            let m = ClientMetrics {
                client_id: Some("ahmed_hassan".into()),
                client_name: Some("Ahmed Hassan".into()),
                client_joined: Some("12 أبريل 2022".into()),
                client_joined_at: chrono::NaiveDate::from_ymd_opt(2022, 4, 12)
                    .and_then(|d| d.and_hms_opt(0, 0, 0))
                    .map(|d| d.and_utc()),
                project_status_raw: Some("مفتوح".into()),
                hiring_rate: radar_core::MetricValue::Value(78.0),
                open_projects: radar_core::MetricValue::Value(1),
                in_progress_projects: radar_core::MetricValue::Value(2),
                ongoing_communications: radar_core::MetricValue::Value(2),
                avg_offer_amount: radar_core::MetricValue::Value(420.0),
                ..ClientMetrics::default()
            };
            j1.job.client_metrics_json = m.to_json_if_non_empty();
        }

        if self.apply_decisions.is_empty() {
            self.apply_decisions.insert(
                1,
                ApplyDecisionRecord {
                    id: 1,
                    job_id: 1,
                    rules_version: 1,
                    profile_version: 1,
                    stage1_passed: true,
                    gate_failures: Vec::new(),
                    score: Some(89),
                    sub_scores: Some(radar_core::ScoreSubScores {
                        client_trust: 86,
                        fit: 94,
                        budget: 88,
                    }),
                    score_tier: Some(ScoreTier::High),
                    decision: ApplyDecisionKind::Apply,
                    rationale: Some(
                        "Strong Rust + MV3 extension fit with a 78% hiring rate client and $500–$1,000 USD budget."
                            .into(),
                    ),
                    top_reasons: vec![
                        "Strong skill match (Rust, TypeScript)".into(),
                        "Good hiring rate (78%)".into(),
                        "Budget $500–$1,000 fits target range".into(),
                    ],
                    risk_flags: vec!["2 ongoing communications".into()],
                    suggested_bid: Some(700.0),
                    suggested_days: Some(7),
                    model_name: Some(radar_core::DEFAULT_GEMINI_DECISION_MODEL_ID.into()),
                    job_content_hash: None,
                    thinking_level: None,
                    llm_refined: true,
                    baseline_score: Some(82),
                    baseline_sub_scores: Some(radar_core::ScoreSubScores {
                        client_trust: 86,
                        fit: 84,
                        budget: 78,
                    }),
                    baseline_score_tier: Some(ScoreTier::High),
                    baseline_decision: Some(ApplyDecisionKind::Apply),
                    refinement_mode: Some(radar_core::EstimateExecutionMode::GeminiDecisions),
                    evaluated_at: now - Duration::minutes(12),
                },
            );
            self.apply_decisions.insert(
                3,
                ApplyDecisionRecord {
                    id: 2,
                    job_id: 3,
                    rules_version: 1,
                    profile_version: 1,
                    stage1_passed: true,
                    gate_failures: Vec::new(),
                    score: Some(72),
                    sub_scores: Some(radar_core::ScoreSubScores {
                        client_trust: 70,
                        fit: 78,
                        budget: 74,
                    }),
                    score_tier: Some(ScoreTier::Mid),
                    decision: ApplyDecisionKind::Review,
                    rationale: Some(
                        "Mid (72/100 · Review): Matches target skill (TypeScript); Client metrics neutral on Nafezly."
                            .into(),
                    ),
                    top_reasons: vec![
                        "Matches target skill (TypeScript)".into(),
                        "Budget fits target range".into(),
                    ],
                    risk_flags: vec!["Missing client metrics".into()],
                    suggested_bid: Some(420.0),
                    suggested_days: Some(10),
                    model_name: None,
                    job_content_hash: None,
                    thinking_level: None,
                    llm_refined: false,
                    baseline_score: None,
                    baseline_sub_scores: None,
                    baseline_score_tier: None,
                    baseline_decision: None,
                    refinement_mode: None,
                    evaluated_at: now - Duration::minutes(25),
                },
            );
        }

        if self.all_drafts.len() < 2 {
            self.all_drafts.push(ProposalDraft {
                id: 2,
                job_id: Some(3),
                platform: Platform::Nafezly,
                external_job_id: Some("902".into()),
                system_prompt_id: Some(1),
                template_id: None,
                prompt_template_id: None,
                draft_text: "مرحبا، يمكنني تنفيذ لوحة التحكم بـ TypeScript و REST API مع [insert timeline] والتواصل عبر واتساب لتأكيد التفاصيل.".into(),
                model_name: Some(radar_core::DEFAULT_GEMINI_MODEL_ID.into()),
                execution_mode: Some(ExecutionMode::DirectApi),
                provider: Some("gemini".into()),
                prompt_snapshot: Some("Stage 2b snapshot".into()),
                suggested_bid: Some(420.0),
                suggested_days: Some(10),
                currency: Some("USD".into()),
                request_id: None,
                error_reason: None,
                expires_at: None,
                user_edited: true,
                style_example_ids: vec![1],
                linter_flags: vec![
                    LinterFlag::UnfilledPlaceholder.as_str().to_string(),
                    LinterFlag::OffPlatformWhatsApp.as_str().to_string(),
                ],
                persona_id: Some("11111111-1111-4111-8111-111111111111".into()),
                persona_name: Some("Default".into()),
                status: DraftStatus::Draft,
                created_at: now - Duration::minutes(24),
                updated_at: now - Duration::minutes(20),
            });
        }
        if let Some(first_draft) = self.all_drafts.iter_mut().find(|d| d.id == 1) {
            first_draft.status = DraftStatus::Queued;
        }

        if self.apply_audit_log.is_empty() {
            self.apply_audit_log = vec![
                ApplyAuditEntry {
                    id: 2,
                    job_key: "mostaql:1293010".into(),
                    stage_reached: "stage2b_drafted".into(),
                    gate_failure_reasons: Vec::new(),
                    client_metrics_snapshot_json: None,
                    profile_version: 1,
                    rules_version: 1,
                    llm_model: Some(radar_core::DEFAULT_GEMINI_MODEL_ID.into()),
                    score: Some(89),
                    rationale: Some("Strong Rust + MV3 fit".into()),
                    prompt_excerpt: None,
                    response_excerpt: None,
                    system_prompt_id: Some(1),
                    style_example_ids: vec![1],
                    linter_flags: Vec::new(),
                    action_taken: "draft_saved".into(),
                    credit_balance_before: Some(8),
                    credit_balance_after: Some(8),
                    error_code: None,
                    occurred_at: now - Duration::minutes(12),
                },
                ApplyAuditEntry {
                    id: 1,
                    job_key: "nafezly:902".into(),
                    stage_reached: "stage2b_drafted".into(),
                    gate_failure_reasons: Vec::new(),
                    client_metrics_snapshot_json: None,
                    profile_version: 1,
                    rules_version: 1,
                    llm_model: Some(radar_core::DEFAULT_GEMINI_MODEL_ID.into()),
                    score: Some(72),
                    rationale: Some("Downgraded to review: linter flags".into()),
                    prompt_excerpt: None,
                    response_excerpt: None,
                    system_prompt_id: Some(1),
                    style_example_ids: vec![1],
                    linter_flags: vec![
                        "unfilled_placeholder".into(),
                        "off_platform_whatsapp".into(),
                    ],
                    action_taken: "draft_saved".into(),
                    credit_balance_before: Some(8),
                    credit_balance_after: Some(8),
                    error_code: None,
                    occurred_at: now - Duration::minutes(24),
                },
            ];
        }

        self.freelancer_profile = FreelancerProfile {
            min_budget: Some(150.0),
            max_budget: Some(2500.0),
            min_delivery_days: Some(2),
            max_delivery_days: Some(45),
            target_skills: vec!["Rust".into(), "TypeScript".into(), "SQLite".into()],
            preferred_languages: vec!["ar".into(), "en".into()],
            available: true,
            active_project_cap: 3,
            khamsat_categories: vec!["برمجة وتطوير".into()],
            hard_exclusions: vec!["wordpress".into(), "wix".into()],
            profile_version: 1,
            updated_at: now,
        };
        self.apply_policy = ApplyPolicy {
            system_prompt_id: Some(1),
            updated_at: now,
            ..ApplyPolicy::default()
        };
        // Populate instant static decisions for any remaining demo jobs so Inbox showcases
        // High (AI refined), neutral Mid (Khamsat missing data), and Low tiers side by side.
        for dj in &self.jobs {
            if self.apply_decisions.contains_key(&dj.id) {
                continue;
            }
            let metrics = dj
                .job
                .client_metrics_json
                .as_deref()
                .and_then(ClientMetrics::from_json_str);
            let s1 = radar_core::evaluate_stage1_gates(
                &dj.job,
                metrics.as_ref(),
                &self.freelancer_profile,
                &self.apply_policy,
                &radar_core::Stage1Context {
                    now,
                    platform_enabled: self.is_platform_enabled(dj.job.platform),
                    sync_state: None,
                    cairo_day_actions_count: 0,
                    last_action_at: None,
                    enforce_account_guardrails: false,
                },
            );
            let static_out = score_job_static(
                &dj.job,
                metrics.as_ref(),
                &self.freelancer_profile,
                &self.apply_policy,
                self.prefill_settings,
                Some(&s1),
                now,
            );
            self.apply_decisions.insert(
                dj.id,
                ApplyDecisionRecord {
                    id: dj.id,
                    job_id: dj.id,
                    rules_version: self.apply_policy.rules_version,
                    profile_version: self.freelancer_profile.profile_version,
                    stage1_passed: s1.passed,
                    gate_failures: s1.failures,
                    score: Some(static_out.score),
                    sub_scores: Some(static_out.sub_scores),
                    score_tier: Some(static_out.tier),
                    decision: static_out.decision,
                    rationale: Some(static_out.rationale),
                    top_reasons: static_out.top_reasons,
                    risk_flags: static_out.risk_flags,
                    suggested_bid: static_out.suggested_bid,
                    suggested_days: static_out.suggested_days,
                    model_name: None,
                    job_content_hash: None,
                    thinking_level: None,
                    llm_refined: false,
                    baseline_score: None,
                    baseline_sub_scores: None,
                    baseline_score_tier: None,
                    baseline_decision: None,
                    refinement_mode: None,
                    evaluated_at: now,
                },
            );
        }
        self.sync_scoring_inputs_from_models();
        self.sync_quota_inputs_from_state();
        self.selected_draft_id = Some(1);
        self.draft_editor_id = None;
        self.sync_draft_editor_for_selection();
    }
}

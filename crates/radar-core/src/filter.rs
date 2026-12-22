use crate::model::{DryRunReport, FilterProfile, KeywordMode, ScrapedJob};
use crate::text::normalize_text;

/// Evaluates whether a single job satisfies a single Filter Profile.
/// Callers composing active profiles should check `profile.enabled` via `evaluate_profiles`.
/// `dry_run_profile` calls this directly so disabled draft profiles can still be previewed.
pub fn evaluate_profile(job: &ScrapedJob, profile: &FilterProfile) -> bool {
    if !profile.platforms.is_empty() && !profile.platforms.contains(&job.platform) {
        return false;
    }

    let haystack = normalize_text(&format!(
        "{}\n{}\n{}\n{}",
        job.title,
        job.description,
        job.category.as_deref().unwrap_or(""),
        job.skills.join(" ")
    ));

    // 1. Exclude keywords always disqualify a job.
    for kw in &profile.exclude_keywords {
        let needle = normalize_text(kw);
        if !needle.is_empty() && haystack.contains(&needle) {
            return false;
        }
    }

    // 2. Include keywords (ANY or ALL mode).
    let normalized_includes: Vec<String> = profile
        .include_keywords
        .iter()
        .map(|kw| normalize_text(kw))
        .filter(|kw| !kw.is_empty())
        .collect();
    if !normalized_includes.is_empty() {
        let matched = match profile.include_mode {
            KeywordMode::Any => normalized_includes.iter().any(|k| haystack.contains(k)),
            KeywordMode::All => normalized_includes.iter().all(|k| haystack.contains(k)),
        };
        if !matched {
            return false;
        }
    }

    // 3. Category/skill tag filter (OR across configured tags).
    let normalized_tags: Vec<String> = profile
        .tags
        .iter()
        .map(|t| normalize_text(t))
        .filter(|t| !t.is_empty())
        .collect();
    if !normalized_tags.is_empty() {
        let mut job_labels: Vec<String> = job.skills.iter().map(|s| normalize_text(s)).collect();
        if let Some(cat) = &job.category {
            let norm_cat = normalize_text(cat);
            if !norm_cat.is_empty() {
                job_labels.push(norm_cat);
            }
        }
        let has_tag = normalized_tags.iter().any(|target| {
            job_labels
                .iter()
                .any(|label| label == target || label.contains(target))
        });
        if !has_tag {
            return false;
        }
    }

    // 4. Budget range filter with `allow_missing_budget`.
    if profile.min_budget.is_some() || profile.max_budget.is_some() {
        match (job.budget_min, job.budget_max) {
            (None, None) => {
                if !profile.allow_missing_budget {
                    return false;
                }
            }
            (min_opt, max_opt) => {
                let job_lo = min_opt.or(max_opt).unwrap_or(0.0);
                let job_hi = max_opt.or(min_opt).unwrap_or(job_lo);
                if let Some(req_min) = profile.min_budget
                    && job_hi < req_min
                {
                    return false;
                }
                if let Some(req_max) = profile.max_budget
                    && job_lo > req_max
                {
                    return false;
                }
            }
        }
    }

    // 5. Max existing offers count.
    if let Some(max_offers) = profile.max_offers
        && let Some(actual_offers) = job.offers_count
        && actual_offers > max_offers
    {
        return false;
    }

    true
}

/// Evaluates all enabled Filter Profiles (logical OR) and returns IDs of every matching profile.
pub fn evaluate_profiles(job: &ScrapedJob, profiles: &[FilterProfile]) -> Vec<i64> {
    profiles
        .iter()
        .filter(|profile| profile.enabled && evaluate_profile(job, profile))
        .map(|profile| profile.id)
        .collect()
}

/// Runs a non-mutating dry-run preview of a draft Filter Profile over local stored jobs.
pub fn dry_run_profile(
    draft: &FilterProfile,
    jobs: &[ScrapedJob],
    max_samples: usize,
) -> DryRunReport {
    let mut matched_count = 0usize;
    let mut samples = Vec::new();
    for job in jobs {
        if evaluate_profile(job, draft) {
            matched_count += 1;
            if samples.len() < max_samples {
                samples.push(job.clone());
            }
        }
    }
    DryRunReport {
        total_evaluated: jobs.len(),
        matched_count,
        samples,
    }
}

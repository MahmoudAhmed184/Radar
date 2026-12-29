use crate::model::{
    DryRunReport, FilterProfile, JobCategory, KeywordMode, Platform, ProjectType,
    ProjectTypeFilter, ScrapedJob,
};
use crate::text::{normalize_text, normalize_text_into};

const CAT_BUSINESS: &[JobCategory] = &[JobCategory::BusinessConsulting];
const CAT_PROGRAMMING: &[JobCategory] = &[JobCategory::ProgrammingDevelopment];
const CAT_AI: &[JobCategory] = &[JobCategory::AiMachineLearning];
const CAT_ENGINEERING: &[JobCategory] = &[JobCategory::EngineeringArchitecture];
const CAT_DESIGN: &[JobCategory] = &[JobCategory::DesignVideoAudio];
const CAT_MARKETING: &[JobCategory] = &[JobCategory::MarketingSales];
const CAT_WRITING: &[JobCategory] = &[JobCategory::WritingTranslation];
const CAT_SUPPORT: &[JobCategory] = &[JobCategory::SupportDataEntry];
const CAT_TRAINING: &[JobCategory] = &[JobCategory::TrainingEducation];
const CAT_TRAINING_AND_SUPPORT: &[JobCategory] = &[
    JobCategory::TrainingEducation,
    JobCategory::SupportDataEntry,
];

pub fn normalize_category(raw: &str) -> String {
    let norm = normalize_text(raw);
    if norm.is_empty() {
        return norm;
    }
    let mut out = String::with_capacity(norm.len());
    let mut after_comma = false;
    for ch in norm.chars() {
        match ch {
            '،' | ',' => {
                if out.ends_with(' ') {
                    out.pop();
                }
                out.push(',');
                after_comma = true;
            }
            ' ' if after_comma => continue,
            other => {
                if after_comma {
                    out.push(' ');
                    after_comma = false;
                }
                out.push(other);
            }
        }
    }
    out
}

/// Deterministically maps a platform's raw scraped category label to zero, one, or more
/// canonical [`JobCategory`] values using exact normalized alias matching.
pub fn map_job_categories(
    platform: Platform,
    raw_category: Option<&str>,
) -> &'static [JobCategory] {
    let Some(raw) = raw_category else {
        return &[];
    };
    let norm = normalize_category(raw);
    if norm.is_empty() {
        return &[];
    }
    match platform {
        Platform::Mostaql => match norm.as_str() {
            "اعمال وخدمات استشاريه" => CAT_BUSINESS,
            "برمجه, تطوير المواقع والتطبيقات" => CAT_PROGRAMMING,
            "ذكاء اصطناعي وتعلم الاله" => CAT_AI,
            "هندسه, عماره وتصميم داخلي" => CAT_ENGINEERING,
            "تصميم, فيديو وصوتيات" => CAT_DESIGN,
            "تسويق الكتروني ومبيعات" => CAT_MARKETING,
            "كتابه, تحرير, ترجمه ولغات" => CAT_WRITING,
            "دعم, مساعده وادخال بيانات" => CAT_SUPPORT,
            "تدريب وتعليم عن بعد" => CAT_TRAINING,
            _ => &[],
        },
        Platform::Khamsat => match norm.as_str() {
            "اعمال" => CAT_BUSINESS,
            "برمجه وتطوير" => CAT_PROGRAMMING,
            "ذكاء اصطناعي وتعلم الاله" => CAT_AI,
            "هندسه وعماره" => CAT_ENGINEERING,
            "تصميم" | "فيديو وانيميشن" | "صوتيات" => CAT_DESIGN,
            "تسويق رقمي" => CAT_MARKETING,
            "كتابه وترجمه" => CAT_WRITING,
            _ => &[],
        },
        Platform::Nafezly => match norm.as_str() {
            "اعمال وخدمات استشاريه واداريه" => CAT_BUSINESS,
            "برمجه, تطوير المواقع والتطبيقات" => CAT_PROGRAMMING,
            "تصميم واعمال فنيه وابداعيه" => CAT_DESIGN,
            "تسويق الكتروني ومبيعات" => CAT_MARKETING,
            "كتابه, صناعه محتوي, ترجمه ولغات" => CAT_WRITING,
            "تدريب, تعليم ومساعده عن بعد" => CAT_TRAINING_AND_SUPPORT,
            _ => &[],
        },
        Platform::Kafiil => match norm.as_str() {
            "اعمال و خدمات استشاريه و اداريه" => CAT_BUSINESS,
            "برمجه, تطوير المواقع و التطبيقات" => CAT_PROGRAMMING,
            "تصميم, فيديو و صوتيات" => CAT_DESIGN,
            "التسويق و المبيعات" => CAT_MARKETING,
            "كتابه, صناعه محتوي, ترجمه و لغات" => CAT_WRITING,
            "تدريب, تعليم و مساعده عن بعد" => CAT_TRAINING_AND_SUPPORT,
            _ => &[],
        },
    }
}

/// Pre-normalized representation of a `FilterProfile` for repeated batch evaluation
/// (avoids re-normalizing keyword/tag strings for every job in dry-run and re-evaluation loops).
pub struct CompiledProfile {
    pub id: i64,
    pub enabled: bool,
    platforms: Vec<Platform>,
    categories: Vec<JobCategory>,
    allow_missing_category: bool,
    project_type_filter: ProjectTypeFilter,
    include_keywords: Vec<String>,
    include_mode: KeywordMode,
    exclude_keywords: Vec<String>,
    tags: Vec<String>,
    min_budget: Option<f64>,
    max_budget: Option<f64>,
    allow_missing_budget: bool,
    max_offers: Option<u32>,
}

impl CompiledProfile {
    pub fn compile(profile: &FilterProfile) -> Self {
        let norm_list = |items: &[String]| -> Vec<String> {
            items
                .iter()
                .map(|s| normalize_text(s))
                .filter(|s| !s.is_empty())
                .collect()
        };
        Self {
            id: profile.id,
            enabled: profile.enabled,
            platforms: profile.platforms.clone(),
            categories: profile.categories.clone(),
            allow_missing_category: profile.allow_missing_category,
            project_type_filter: profile.project_type_filter,
            include_keywords: norm_list(&profile.include_keywords),
            include_mode: profile.include_mode,
            exclude_keywords: norm_list(&profile.exclude_keywords),
            tags: norm_list(&profile.tags),
            min_budget: profile.min_budget,
            max_budget: profile.max_budget,
            allow_missing_budget: profile.allow_missing_budget,
            max_offers: profile.max_offers,
        }
    }

    pub fn matches_job(&self, job: &ScrapedJob) -> bool {
        if !self.platforms.is_empty() && !self.platforms.contains(&job.platform) {
            return false;
        }
        if !self.matches_project_type(job) {
            return false;
        }
        if !self.matches_category(job) {
            return false;
        }
        if !self.matches_budget_and_offers(job) {
            return false;
        }
        let haystack = normalize_job_haystack(job);
        let labels = if self.tags.is_empty() {
            Vec::new()
        } else {
            normalize_job_labels(job)
        };
        self.matches_text(&haystack, &labels)
    }

    fn matches_project_type(&self, job: &ScrapedJob) -> bool {
        match self.project_type_filter {
            ProjectTypeFilter::All => true,
            ProjectTypeFilter::Fixed => job.project_type == Some(ProjectType::Fixed),
            ProjectTypeFilter::Recurring => job.project_type == Some(ProjectType::Recurring),
        }
    }

    fn matches_category(&self, job: &ScrapedJob) -> bool {
        if self.categories.is_empty() {
            return true;
        }
        let mapped = map_job_categories(job.platform, job.category.as_deref());
        if mapped.is_empty() {
            return self.allow_missing_category;
        }
        mapped.iter().any(|cat| self.categories.contains(cat))
    }

    fn matches_budget_and_offers(&self, job: &ScrapedJob) -> bool {
        // Budget range filter with `allow_missing_budget`.
        if self.min_budget.is_some() || self.max_budget.is_some() {
            match (job.budget_min, job.budget_max) {
                (None, None) => {
                    if !self.allow_missing_budget {
                        return false;
                    }
                }
                (min_opt, max_opt) => {
                    let job_lo = min_opt.or(max_opt).unwrap_or(0.0);
                    let job_hi = max_opt.or(min_opt).unwrap_or(job_lo);
                    if let Some(req_min) = self.min_budget
                        && job_hi < req_min
                    {
                        return false;
                    }
                    if let Some(req_max) = self.max_budget
                        && job_lo > req_max
                    {
                        return false;
                    }
                }
            }
        }

        // Max existing offers count.
        // A DOM-capped lower bound (e.g. Mostaql `50+`) fails whenever max_offers <= offers.
        if let Some(max_offers) = self.max_offers
            && let Some(actual_offers) = job.offers_count
            && (actual_offers > max_offers
                || (job.offers_count_is_lower_bound && actual_offers >= max_offers))
        {
            return false;
        }

        true
    }

    fn matches_text(&self, haystack: &str, job_labels: &[String]) -> bool {
        // 1. Exclude keywords always disqualify a job.
        for needle in &self.exclude_keywords {
            if haystack.contains(needle.as_str()) {
                return false;
            }
        }

        // 2. Include keywords (ANY or ALL mode).
        if !self.include_keywords.is_empty() {
            let matched = match self.include_mode {
                KeywordMode::Any => self
                    .include_keywords
                    .iter()
                    .any(|k| haystack.contains(k.as_str())),
                KeywordMode::All => self
                    .include_keywords
                    .iter()
                    .all(|k| haystack.contains(k.as_str())),
            };
            if !matched {
                return false;
            }
        }

        // 3. Skill tag filter (OR across configured tags; inspects job.skills only).
        if !self.tags.is_empty() {
            let has_tag = self.tags.iter().any(|target| {
                job_labels
                    .iter()
                    .any(|label| label == target || label.contains(target.as_str()))
            });
            if !has_tag {
                return false;
            }
        }

        true
    }
}

pub(crate) fn normalize_job_haystack(job: &ScrapedJob) -> String {
    let mut out = String::with_capacity(
        job.title.len()
            + job.description.len()
            + job.category.as_deref().map_or(0, str::len)
            + job.skills.iter().map(String::len).sum::<usize>()
            + job.skills.len()
            + 4,
    );
    normalize_text_into(&job.title, &mut out);
    if !job.description.is_empty() {
        if !out.is_empty() {
            out.push(' ');
        }
        normalize_text_into(&job.description, &mut out);
    }
    if let Some(cat) = &job.category
        && !cat.is_empty()
    {
        if !out.is_empty() {
            out.push(' ');
        }
        normalize_text_into(cat, &mut out);
    }
    for skill in &job.skills {
        if !skill.is_empty() {
            if !out.is_empty() {
                out.push(' ');
            }
            normalize_text_into(skill, &mut out);
        }
    }
    out
}

fn normalize_job_labels(job: &ScrapedJob) -> Vec<String> {
    job.skills.iter().map(|s| normalize_text(s)).collect()
}

/// Evaluates whether a single job satisfies a single Filter Profile.
/// Callers composing active profiles should check `profile.enabled` via `evaluate_profiles`.
/// `dry_run_profile` calls `CompiledProfile` directly so disabled draft profiles can still be previewed.
pub fn evaluate_profile(job: &ScrapedJob, profile: &FilterProfile) -> bool {
    CompiledProfile::compile(profile).matches_job(job)
}

/// Evaluates a job against pre-compiled enabled Filter Profiles, normalizing job text once.
pub fn evaluate_compiled_profiles(job: &ScrapedJob, profiles: &[CompiledProfile]) -> Vec<i64> {
    let candidates: Vec<&CompiledProfile> = profiles
        .iter()
        .filter(|p| {
            p.enabled
                && (p.platforms.is_empty() || p.platforms.contains(&job.platform))
                && p.matches_project_type(job)
                && p.matches_category(job)
                && p.matches_budget_and_offers(job)
        })
        .collect();
    if candidates.is_empty() {
        return Vec::new();
    }
    let haystack = normalize_job_haystack(job);
    let need_labels = candidates.iter().any(|p| !p.tags.is_empty());
    let labels = if need_labels {
        normalize_job_labels(job)
    } else {
        Vec::new()
    };
    candidates
        .into_iter()
        .filter(|p| p.matches_text(&haystack, &labels))
        .map(|p| p.id)
        .collect()
}

/// Evaluates all enabled Filter Profiles (logical OR) and returns IDs of every matching profile.
pub fn evaluate_profiles(job: &ScrapedJob, profiles: &[FilterProfile]) -> Vec<i64> {
    let compiled: Vec<CompiledProfile> = profiles
        .iter()
        .filter(|p| p.enabled)
        .map(CompiledProfile::compile)
        .collect();
    evaluate_compiled_profiles(job, &compiled)
}

/// Runs a non-mutating dry-run preview of a draft Filter Profile over local stored jobs.
pub fn dry_run_profile(
    draft: &FilterProfile,
    jobs: &[ScrapedJob],
    max_samples: usize,
) -> DryRunReport {
    let compiled = CompiledProfile::compile(draft);
    let mut matched_count = 0usize;
    let mut samples = Vec::new();
    for job in jobs {
        if compiled.matches_job(job) {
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

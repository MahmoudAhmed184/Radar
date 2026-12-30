use crate::filter::{map_job_categories, normalize_job_haystack};
use crate::model::{JobCategory, KeywordMode, Platform, ProjectType, ScrapedJob};
use crate::persona::{FreelancerPersona, PersonaLanguage};
use crate::prefill::{
    DefaultTemplate, EXTRA_DAYS_MAX, PRICE_POSITION_PCT_MAX, PrefillPricingConfig,
    ResolvedDefaultTemplate, TemplateMatchReason, job_category_lookup_keys,
};
use crate::proposal::{DraftStatus, PromptTemplate, ProposalDraft, SystemPrompt};
use crate::scoring::detect_job_language;
use crate::text::normalize_text;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fmt;
use std::str::FromStr;

/// Maximum Unicode scalar values allowed in an Apply Rule name (`#63`).
pub const APPLY_RULE_NAME_MAX_CHARS: usize = 80;

fn default_true() -> bool {
    true
}

/// Action triggered by clicking the unified **Apply** button (in Radar or on a job popup)
/// when no saved draft already exists for the job (`#63`, `#165`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApplyAction {
    #[default]
    PrefillTemplate,
    OpenPropose,
    AiGenerateAndPrefill,
}

impl ApplyAction {
    pub const ALL: [ApplyAction; 3] = [
        ApplyAction::PrefillTemplate,
        ApplyAction::OpenPropose,
        ApplyAction::AiGenerateAndPrefill,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ApplyAction::PrefillTemplate => "prefill_template",
            ApplyAction::OpenPropose => "open_propose",
            ApplyAction::AiGenerateAndPrefill => "ai_generate_and_prefill",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            ApplyAction::PrefillTemplate => "Prefill with template",
            ApplyAction::OpenPropose => "Open Composer",
            ApplyAction::AiGenerateAndPrefill => "Propose with AI",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            ApplyAction::PrefillTemplate => "Prefill",
            ApplyAction::OpenPropose => "Open Composer",
            ApplyAction::AiGenerateAndPrefill => "Propose with AI",
        }
    }

    pub fn index(self) -> usize {
        match self {
            ApplyAction::PrefillTemplate => 0,
            ApplyAction::OpenPropose => 1,
            ApplyAction::AiGenerateAndPrefill => 2,
        }
    }

    pub fn from_index(idx: usize) -> Self {
        match idx {
            1 => ApplyAction::OpenPropose,
            2 => ApplyAction::AiGenerateAndPrefill,
            _ => ApplyAction::PrefillTemplate,
        }
    }
}

impl fmt::Display for ApplyAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ApplyAction {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "prefill_template" | "prefill" => Ok(ApplyAction::PrefillTemplate),
            "open_propose" | "propose" | "open_composer" => Ok(ApplyAction::OpenPropose),
            "ai_generate_and_prefill" | "ai_prefill" => Ok(ApplyAction::AiGenerateAndPrefill),
            other => Err(format!("unknown apply action: {other}")),
        }
    }
}

/// Global opt-in kill switch and fallback default for guarded auto-submit (`#166`).
///
/// - `Off` (default): hard kill switch blocking all auto-submit even if a rule enables it.
/// - `RulesOnly`: only auto-submit when a matching Apply Rule sets `auto_submit: Some(true)`.
/// - `DefaultOn`: auto-submit unmatched jobs unless a matching Apply Rule sets `auto_submit: Some(false)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoSubmitMode {
    #[default]
    Off,
    RulesOnly,
    DefaultOn,
}

impl AutoSubmitMode {
    pub const ALL: [AutoSubmitMode; 3] = [
        AutoSubmitMode::Off,
        AutoSubmitMode::RulesOnly,
        AutoSubmitMode::DefaultOn,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            AutoSubmitMode::Off => "off",
            AutoSubmitMode::RulesOnly => "rules_only",
            AutoSubmitMode::DefaultOn => "default_on",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            AutoSubmitMode::Off => "Off (kill switch)",
            AutoSubmitMode::RulesOnly => "Rules only",
            AutoSubmitMode::DefaultOn => "Default on",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            AutoSubmitMode::Off => "Off",
            AutoSubmitMode::RulesOnly => "Rules only",
            AutoSubmitMode::DefaultOn => "Default on",
        }
    }

    pub fn index(self) -> usize {
        match self {
            AutoSubmitMode::Off => 0,
            AutoSubmitMode::RulesOnly => 1,
            AutoSubmitMode::DefaultOn => 2,
        }
    }

    pub fn from_index(idx: usize) -> Self {
        match idx {
            1 => AutoSubmitMode::RulesOnly,
            2 => AutoSubmitMode::DefaultOn,
            _ => AutoSubmitMode::Off,
        }
    }
}

impl fmt::Display for AutoSubmitMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AutoSubmitMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "disabled" => Ok(AutoSubmitMode::Off),
            "rules_only" | "rules" => Ok(AutoSubmitMode::RulesOnly),
            "default_on" | "on" => Ok(AutoSubmitMode::DefaultOn),
            other => Err(format!("unknown auto-submit mode: {other}")),
        }
    }
}

/// Ordered Apply Rule stored in desktop SQLite (`apply_rules`, `#63`).
///
/// Completely separate from Inbox `FilterProfile`s — never changes Inbox matching or alerts.
/// All match conditions are optional (empty / `None` = match any).
/// All setting overrides are optional (`None` = inherit from lower rules / defaults).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApplyRule {
    pub id: i64,
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub sort_order: i64,
    // Optional match conditions (empty / None = match any)
    #[serde(default)]
    pub platforms: Vec<Platform>,
    #[serde(default)]
    pub categories: Vec<JobCategory>,
    #[serde(default)]
    pub project_type_filter: Option<ProjectType>,
    #[serde(default)]
    pub include_keywords: Vec<String>,
    #[serde(default)]
    pub include_mode: KeywordMode,
    #[serde(default)]
    pub exclude_keywords: Vec<String>,
    #[serde(default)]
    pub language: Option<PersonaLanguage>,
    #[serde(default)]
    pub min_budget: Option<f64>,
    #[serde(default)]
    pub max_budget: Option<f64>,
    #[serde(default)]
    pub max_offers: Option<u32>,
    #[serde(default)]
    pub min_score: Option<u8>,
    #[serde(default)]
    pub filter_profile_id: Option<i64>,
    // Optional setting overrides (None = keep inheriting)
    #[serde(default)]
    pub apply_action: Option<ApplyAction>,
    #[serde(default)]
    pub app_apply_action: Option<ApplyAction>,
    #[serde(default)]
    pub notification_apply_action: Option<ApplyAction>,
    #[serde(default)]
    pub default_template_id: Option<i64>,
    #[serde(default)]
    pub persona_id: Option<String>,
    #[serde(default)]
    pub system_prompt_id: Option<i64>,
    #[serde(default)]
    pub prompt_template_id: Option<i64>,
    #[serde(default)]
    pub include_style_examples: Option<bool>,
    #[serde(default)]
    pub price_position_pct: Option<u8>,
    #[serde(default)]
    pub extra_days: Option<u16>,
    /// Separate opt-in auto-submit override (`None` = inherit, `Some(true)` = arm, `Some(false)` = force off) (`#166`).
    #[serde(default)]
    pub auto_submit: Option<bool>,
    #[serde(default)]
    pub app_apply_auto_submit: Option<bool>,
    #[serde(default)]
    pub notification_apply_auto_submit: Option<bool>,
    /// Separate opt-in background arrival auto-apply override (`None` = inherit, `Some(true)` = enable, `Some(false)` = force off) (`#167`).
    #[serde(default)]
    pub auto_apply_on_arrival: Option<bool>,
}

impl Default for ApplyRule {
    fn default() -> Self {
        Self {
            id: 0,
            name: String::new(),
            enabled: true,
            sort_order: 0,
            platforms: Vec::new(),
            categories: Vec::new(),
            project_type_filter: None,
            include_keywords: Vec::new(),
            include_mode: KeywordMode::Any,
            exclude_keywords: Vec::new(),
            language: None,
            min_budget: None,
            max_budget: None,
            max_offers: None,
            min_score: None,
            filter_profile_id: None,
            apply_action: None,
            app_apply_action: None,
            notification_apply_action: None,
            default_template_id: None,
            persona_id: None,
            system_prompt_id: None,
            prompt_template_id: None,
            include_style_examples: None,
            price_position_pct: None,
            extra_days: None,
            auto_submit: None,
            app_apply_auto_submit: None,
            notification_apply_auto_submit: None,
            auto_apply_on_arrival: None,
        }
    }
}

/// Validates and normalizes an [`ApplyRule`] before persistence (`#63`).
pub fn validate_apply_rule(rule: &ApplyRule) -> Result<ApplyRule, String> {
    let name = rule.name.trim();
    if name.is_empty() {
        return Err("Rule name cannot be empty.".to_string());
    }
    if name.chars().count() > APPLY_RULE_NAME_MAX_CHARS {
        return Err(format!(
            "Rule name must be at most {APPLY_RULE_NAME_MAX_CHARS} characters."
        ));
    }

    if let Some(min_b) = rule.min_budget
        && (!min_b.is_finite() || min_b < 0.0)
    {
        return Err("Min budget must be a non-negative number.".to_string());
    }
    if let Some(max_b) = rule.max_budget
        && (!max_b.is_finite() || max_b < 0.0)
    {
        return Err("Max budget must be a non-negative number.".to_string());
    }
    if let (Some(min_b), Some(max_b)) = (rule.min_budget, rule.max_budget)
        && min_b > max_b
    {
        return Err("Min budget cannot exceed max budget.".to_string());
    }
    if let Some(min_s) = rule.min_score
        && min_s > 100
    {
        return Err("Min score must be between 0 and 100.".to_string());
    }
    if let Some(pct) = rule.price_position_pct
        && pct > PRICE_POSITION_PCT_MAX
    {
        return Err(format!(
            "Price position must be between 0 and {PRICE_POSITION_PCT_MAX}%."
        ));
    }
    if let Some(days) = rule.extra_days
        && days > EXTRA_DAYS_MAX
    {
        return Err(format!(
            "Extra delivery days must be between 0 and {EXTRA_DAYS_MAX}."
        ));
    }

    let mut platforms = Vec::new();
    for &p in &rule.platforms {
        if !platforms.contains(&p) {
            platforms.push(p);
        }
    }
    let mut categories = Vec::new();
    for &c in &rule.categories {
        if !categories.contains(&c) {
            categories.push(c);
        }
    }
    let clean_keywords = |items: &[String]| -> Vec<String> {
        items
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    };
    let persona_id = rule
        .persona_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    Ok(ApplyRule {
        id: rule.id,
        name: name.to_string(),
        enabled: rule.enabled,
        sort_order: rule.sort_order,
        platforms,
        categories,
        project_type_filter: rule.project_type_filter,
        include_keywords: clean_keywords(&rule.include_keywords),
        include_mode: rule.include_mode,
        exclude_keywords: clean_keywords(&rule.exclude_keywords),
        language: rule.language,
        min_budget: rule.min_budget,
        max_budget: rule.max_budget,
        max_offers: rule.max_offers,
        min_score: rule.min_score,
        filter_profile_id: rule.filter_profile_id.filter(|&id| id > 0),
        apply_action: rule.apply_action,
        app_apply_action: rule.app_apply_action,
        notification_apply_action: rule.notification_apply_action,
        default_template_id: rule.default_template_id.filter(|&id| id > 0),
        persona_id,
        system_prompt_id: rule.system_prompt_id.filter(|&id| id > 0),
        prompt_template_id: rule.prompt_template_id.filter(|&id| id > 0),
        include_style_examples: rule.include_style_examples,
        price_position_pct: rule.price_position_pct,
        extra_days: rule.extra_days,
        auto_submit: rule.auto_submit,
        app_apply_auto_submit: rule.app_apply_auto_submit,
        notification_apply_auto_submit: rule.notification_apply_auto_submit,
        auto_apply_on_arrival: rule.auto_apply_on_arrival,
    })
}

/// Runtime job inputs supplied to the shared Apply Rules resolver (`#63`).
#[derive(Debug, Clone, Copy)]
pub struct ApplyRuleMatchContext<'a> {
    pub job: &'a ScrapedJob,
    pub detected_language: PersonaLanguage,
    pub latest_score: Option<u8>,
    pub matched_profile_ids: &'a [i64],
}

impl<'a> ApplyRuleMatchContext<'a> {
    pub fn from_job(
        job: &'a ScrapedJob,
        latest_score: Option<u8>,
        matched_profile_ids: &'a [i64],
    ) -> Self {
        Self {
            job,
            detected_language: detect_job_language(job),
            latest_score,
            matched_profile_ids,
        }
    }
}

/// Evaluates whether a rule's match conditions satisfy `ctx`, ignoring `rule.enabled`.
pub fn apply_rule_conditions_match(rule: &ApplyRule, ctx: &ApplyRuleMatchContext<'_>) -> bool {
    let job = ctx.job;

    if !rule.platforms.is_empty() && !rule.platforms.contains(&job.platform) {
        return false;
    }

    if !rule.categories.is_empty() {
        let mapped = map_job_categories(job.platform, job.category.as_deref());
        if mapped.is_empty() || !mapped.iter().any(|cat| rule.categories.contains(cat)) {
            return false;
        }
    }

    if let Some(req_pt) = rule.project_type_filter
        && job.project_type != Some(req_pt)
    {
        return false;
    }

    if let Some(req_lang) = rule.language
        && ctx.detected_language != req_lang
    {
        return false;
    }

    if rule.min_budget.is_some() || rule.max_budget.is_some() {
        let min_opt = job.budget_min.filter(|v| v.is_finite());
        let max_opt = job.budget_max.filter(|v| v.is_finite());
        match (min_opt, max_opt) {
            (None, None) => return false,
            (lo_opt, hi_opt) => {
                let job_lo = lo_opt.or(hi_opt).unwrap_or(0.0);
                let job_hi = hi_opt.or(lo_opt).unwrap_or(job_lo);
                if let Some(req_min) = rule.min_budget
                    && job_hi < req_min
                {
                    return false;
                }
                if let Some(req_max) = rule.max_budget
                    && job_lo > req_max
                {
                    return false;
                }
            }
        }
    }

    if let Some(max_offers) = rule.max_offers {
        let Some(actual_offers) = job.offers_count else {
            return false;
        };
        if actual_offers > max_offers
            || (job.offers_count_is_lower_bound && actual_offers >= max_offers)
        {
            return false;
        }
    }

    if let Some(min_score) = rule.min_score {
        let Some(actual_score) = ctx.latest_score else {
            return false;
        };
        if actual_score < min_score {
            return false;
        }
    }

    if let Some(req_profile_id) = rule.filter_profile_id
        && !ctx.matched_profile_ids.contains(&req_profile_id)
    {
        return false;
    }

    let norm_list = |items: &[String]| -> Vec<String> {
        items
            .iter()
            .map(|s| normalize_text(s))
            .filter(|s| !s.is_empty())
            .collect()
    };
    let exclude = norm_list(&rule.exclude_keywords);
    let include = norm_list(&rule.include_keywords);
    if !exclude.is_empty() || !include.is_empty() {
        let haystack = normalize_job_haystack(job);
        for needle in &exclude {
            if haystack.contains(needle.as_str()) {
                return false;
            }
        }
        if !include.is_empty() {
            let matched = match rule.include_mode {
                KeywordMode::Any => include.iter().any(|k| haystack.contains(k.as_str())),
                KeywordMode::All => include.iter().all(|k| haystack.contains(k.as_str())),
            };
            if !matched {
                return false;
            }
        }
    }

    true
}

/// Evaluates whether an [`ApplyRule`] is enabled and matches `ctx`.
pub fn apply_rule_matches(rule: &ApplyRule, ctx: &ApplyRuleMatchContext<'_>) -> bool {
    rule.enabled && apply_rule_conditions_match(rule, ctx)
}

/// Provenance explaining which rule or fallback supplied an effective Apply setting (`#63`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplySettingSource {
    Rule { rule_id: i64, rule_name: String },
    CategoryDefault,
    LanguageDefault,
    GlobalDefault,
    GlobalOverride,
}

impl ApplySettingSource {
    pub fn rule_ref(&self) -> Option<MatchedApplyRule> {
        match self {
            ApplySettingSource::Rule { rule_id, rule_name } => Some(MatchedApplyRule {
                id: *rule_id,
                name: rule_name.clone(),
            }),
            _ => None,
        }
    }

    pub fn display_label(&self) -> String {
        match self {
            ApplySettingSource::Rule { rule_name, .. } => format!("Rule: {rule_name}"),
            ApplySettingSource::CategoryDefault => "Category default".to_string(),
            ApplySettingSource::LanguageDefault => "Language default".to_string(),
            ApplySettingSource::GlobalDefault => "Global default".to_string(),
            ApplySettingSource::GlobalOverride => "Override".to_string(),
        }
    }
}

/// One resolved setting paired with its provenance (`#63`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSetting<T> {
    pub value: T,
    pub source: ApplySettingSource,
}

/// Identity of an Apply Rule that matched a job (`#63`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchedApplyRule {
    pub id: i64,
    pub name: String,
}

/// Existing defaults supplied to [`resolve_apply_settings`] for fallback after rule stacking (`#63`, `#166`).
#[derive(Debug, Clone, Copy)]
pub struct ApplyResolutionDefaults<'a> {
    pub default_apply_action: ApplyAction,
    pub app_apply_action: ApplyAction,
    pub notification_apply_action: ApplyAction,
    pub app_apply_auto_submit: bool,
    pub notification_apply_auto_submit: bool,
    pub app_apply_override_rules: bool,
    pub notification_apply_override_rules: bool,
    pub auto_submit_mode: AutoSubmitMode,
    pub default_templates: &'a [DefaultTemplate],
    pub personas: &'a [FreelancerPersona],
    pub system_prompts: &'a [SystemPrompt],
    pub prompt_templates: &'a [PromptTemplate],
    pub last_used_prompt_template_id: Option<i64>,
    pub default_include_style_examples: bool,
    pub prefill_pricing: PrefillPricingConfig,
}

/// Complete resolved Apply configuration and rule provenance for a single job (`#63`, `#166`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedApplySettings {
    pub detected_language: PersonaLanguage,
    /// Every enabled rule whose conditions matched, in `(sort_order ASC, id ASC)` order.
    pub matched_rules: Vec<MatchedApplyRule>,
    /// Distinct rules that won at least one effective setting, in priority order.
    pub winning_rules: Vec<MatchedApplyRule>,
    pub apply_action: ResolvedSetting<ApplyAction>,
    pub app_apply_action: ResolvedSetting<ApplyAction>,
    pub notification_apply_action: ResolvedSetting<ApplyAction>,
    pub auto_submit: ResolvedSetting<bool>,
    pub app_apply_auto_submit: ResolvedSetting<bool>,
    pub notification_apply_auto_submit: ResolvedSetting<bool>,
    pub auto_apply_on_arrival: ResolvedSetting<bool>,
    pub default_template: Option<ResolvedSetting<DefaultTemplate>>,
    pub persona: Option<ResolvedSetting<FreelancerPersona>>,
    pub system_prompt: Option<ResolvedSetting<SystemPrompt>>,
    pub prompt_template: Option<ResolvedSetting<PromptTemplate>>,
    pub include_style_examples: ResolvedSetting<bool>,
    pub price_position_pct: ResolvedSetting<u8>,
    pub extra_days: ResolvedSetting<u16>,
}

fn format_rule_names_summary(rules: &[MatchedApplyRule]) -> String {
    match rules.len() {
        0 => "Defaults".to_string(),
        1 => format!("Rule: {}", rules[0].name),
        _ => {
            let names: Vec<&str> = rules.iter().map(|r| r.name.as_str()).collect();
            format!("Rules: {}", names.join(", "))
        }
    }
}

fn collect_distinct_rules<'a>(
    sources: impl IntoIterator<Item = Option<&'a ApplySettingSource>>,
    priority_order: &[MatchedApplyRule],
) -> Vec<MatchedApplyRule> {
    let mut ids = HashSet::new();
    for src in sources.into_iter().flatten() {
        if let ApplySettingSource::Rule { rule_id, .. } = src {
            ids.insert(*rule_id);
        }
    }
    priority_order
        .iter()
        .filter(|r| ids.contains(&r.id))
        .cloned()
        .collect()
}

impl ResolvedApplySettings {
    /// Effective pricing config (`price_position_pct`, `extra_days`) produced by stacking.
    pub fn pricing_config(&self) -> PrefillPricingConfig {
        PrefillPricingConfig {
            price_position_pct: self.price_position_pct.value,
            extra_days: self.extra_days.value,
        }
        .clamped()
    }

    /// Converts the resolved static template into a [`ResolvedDefaultTemplate`] when present.
    pub fn resolved_default_template(&self) -> Option<ResolvedDefaultTemplate> {
        self.default_template.as_ref().map(|r| {
            let reason = match r.source {
                ApplySettingSource::Rule { .. } => TemplateMatchReason::ApplyRule,
                ApplySettingSource::CategoryDefault => TemplateMatchReason::CategoryMatch,
                ApplySettingSource::LanguageDefault
                | ApplySettingSource::GlobalDefault
                | ApplySettingSource::GlobalOverride => TemplateMatchReason::GlobalDefault,
            };
            ResolvedDefaultTemplate {
                template: r.value.clone(),
                reason,
            }
        })
    }

    /// Returns whether auto-submit is armed for a direct button click (`App Apply` or
    /// `Popup Apply`), before runtime score/cap/quota/content/DOM guardrails execute.
    pub fn is_button_auto_submit_armed(
        &self,
        action: ApplyAction,
        button_auto_submit: bool,
        platform: Platform,
        platform_auto_submit_enabled: bool,
        prefill_handoff_paused: bool,
    ) -> bool {
        !prefill_handoff_paused
            && button_auto_submit
            && platform.supports_auto_submit()
            && platform_auto_submit_enabled
            && matches!(
                action,
                ApplyAction::PrefillTemplate | ApplyAction::AiGenerateAndPrefill
            )
    }

    /// Returns whether the configured auto-submit toggle is enabled for `trigger`.
    pub fn is_trigger_auto_submit_enabled(
        &self,
        trigger: crate::auto_submit::AutoSubmitTrigger,
        mode: AutoSubmitMode,
    ) -> bool {
        match trigger {
            crate::auto_submit::AutoSubmitTrigger::App => self.app_apply_auto_submit.value,
            crate::auto_submit::AutoSubmitTrigger::Notification => {
                self.notification_apply_auto_submit.value
            }
            crate::auto_submit::AutoSubmitTrigger::Arrival => {
                mode != AutoSubmitMode::Off && self.auto_submit.value
            }
        }
    }

    /// Distinct winning rules that supplied any Prefill-relevant setting (`apply_action`,
    /// `auto_submit`, `auto_apply_on_arrival`, `default_template`, `price_position_pct`, `extra_days`).
    pub fn prefill_winning_rules(&self) -> Vec<MatchedApplyRule> {
        collect_distinct_rules(
            [
                Some(&self.apply_action.source),
                Some(&self.auto_submit.source),
                Some(&self.auto_apply_on_arrival.source),
                self.default_template.as_ref().map(|r| &r.source),
                Some(&self.price_position_pct.source),
                Some(&self.extra_days.source),
            ],
            &self.matched_rules,
        )
    }

    /// Distinct winning rules that supplied any Composer-relevant setting (`apply_action`,
    /// `persona`, `system_prompt`, `prompt_template`, `include_style_examples`,
    /// `price_position_pct`, `extra_days`).
    pub fn composer_winning_rules(&self) -> Vec<MatchedApplyRule> {
        collect_distinct_rules(
            [
                Some(&self.apply_action.source),
                self.persona.as_ref().map(|r| &r.source),
                self.system_prompt.as_ref().map(|r| &r.source),
                self.prompt_template.as_ref().map(|r| &r.source),
                Some(&self.include_style_examples.source),
                Some(&self.price_position_pct.source),
                Some(&self.extra_days.source),
            ],
            &self.matched_rules,
        )
    }

    /// Compact summary label for **Prefill Preview** naming winning rule(s) (or `"Defaults"`).
    pub fn summary_for_prefill(&self) -> String {
        format_rule_names_summary(&self.prefill_winning_rules())
    }

    /// Compact summary label for **Composer** naming winning rule(s) (or `"Defaults"`).
    pub fn summary_for_composer(&self) -> String {
        format_rule_names_summary(&self.composer_winning_rules())
    }

    /// Compact summary label across all 8 settings.
    pub fn summary_all(&self) -> String {
        format_rule_names_summary(&self.winning_rules)
    }
}

/// Resolves the fallback static [`DefaultTemplate`] (category match -> global default) from a slice.
pub fn resolve_default_template_fallback(
    templates: &[DefaultTemplate],
    platform: Platform,
    raw_category: Option<&str>,
) -> Option<ResolvedSetting<DefaultTemplate>> {
    for key in job_category_lookup_keys(platform, raw_category) {
        if let Some(tpl) = templates.iter().find(|t| {
            t.normalized_category.as_deref() == Some(key.as_str()) && !t.body.trim().is_empty()
        }) {
            return Some(ResolvedSetting {
                value: tpl.clone(),
                source: ApplySettingSource::CategoryDefault,
            });
        }
    }
    templates
        .iter()
        .find(|t| t.is_default && !t.body.trim().is_empty())
        .cloned()
        .map(|tpl| ResolvedSetting {
            value: tpl,
            source: ApplySettingSource::GlobalDefault,
        })
}

/// Resolves the fallback [`FreelancerPersona`] for a job language (default matching language ->
/// first matching language -> global default -> first persona).
pub fn resolve_persona_fallback(
    personas: &[FreelancerPersona],
    detected_language: PersonaLanguage,
) -> Option<ResolvedSetting<FreelancerPersona>> {
    if let Some(p) = personas
        .iter()
        .find(|p| p.language == detected_language && p.is_default)
        .or_else(|| personas.iter().find(|p| p.language == detected_language))
    {
        return Some(ResolvedSetting {
            value: p.clone(),
            source: ApplySettingSource::LanguageDefault,
        });
    }
    personas
        .iter()
        .find(|p| p.is_default)
        .or_else(|| personas.first())
        .cloned()
        .map(|p| ResolvedSetting {
            value: p,
            source: ApplySettingSource::GlobalDefault,
        })
}

/// Shared Apply Rules resolver used by app **Apply**, **Prefill Preview**, **Composer**,
/// and notification **Prefill** (`#63`).
///
/// 1. Scans enabled `apply_rules` ordered strictly by `(sort_order ASC, id ASC)`.
/// 2. Fills each unresolved setting from the first matching rule that sets it (field-by-field stacking).
/// 3. Fills any remaining blank settings from category/language/global defaults.
pub fn resolve_apply_settings(
    rules: &[ApplyRule],
    ctx: &ApplyRuleMatchContext<'_>,
    defaults: &ApplyResolutionDefaults<'_>,
) -> ResolvedApplySettings {
    let mut ordered: Vec<&ApplyRule> = rules.iter().filter(|r| r.enabled).collect();
    ordered.sort_by(|a, b| {
        a.sort_order
            .cmp(&b.sort_order)
            .then_with(|| a.id.cmp(&b.id))
    });

    let mut matched_rules: Vec<MatchedApplyRule> = Vec::new();
    let mut apply_action: Option<ResolvedSetting<ApplyAction>> = None;
    let mut app_apply_action: Option<ResolvedSetting<ApplyAction>> = None;
    let mut notification_apply_action: Option<ResolvedSetting<ApplyAction>> = None;
    let mut auto_submit: Option<ResolvedSetting<bool>> = None;
    let mut app_apply_auto_submit: Option<ResolvedSetting<bool>> = None;
    let mut notification_apply_auto_submit: Option<ResolvedSetting<bool>> = None;
    let mut auto_apply_on_arrival: Option<ResolvedSetting<bool>> = None;
    let mut default_template: Option<ResolvedSetting<DefaultTemplate>> = None;
    let mut persona: Option<ResolvedSetting<FreelancerPersona>> = None;
    let mut system_prompt: Option<ResolvedSetting<SystemPrompt>> = None;
    let mut prompt_template: Option<ResolvedSetting<PromptTemplate>> = None;
    let mut include_style_examples: Option<ResolvedSetting<bool>> = None;
    let mut price_position_pct: Option<ResolvedSetting<u8>> = None;
    let mut extra_days: Option<ResolvedSetting<u16>> = None;

    for rule in ordered {
        if !apply_rule_conditions_match(rule, ctx) {
            continue;
        }
        matched_rules.push(MatchedApplyRule {
            id: rule.id,
            name: rule.name.clone(),
        });
        let source = || ApplySettingSource::Rule {
            rule_id: rule.id,
            rule_name: rule.name.clone(),
        };

        if apply_action.is_none()
            && let Some(action) = rule.apply_action
        {
            apply_action = Some(ResolvedSetting {
                value: action,
                source: source(),
            });
        }

        if !defaults.app_apply_override_rules
            && app_apply_action.is_none()
            && let Some(action) = rule.app_apply_action
        {
            app_apply_action = Some(ResolvedSetting {
                value: action,
                source: source(),
            });
        }

        if !defaults.notification_apply_override_rules
            && notification_apply_action.is_none()
            && let Some(action) = rule.notification_apply_action
        {
            notification_apply_action = Some(ResolvedSetting {
                value: action,
                source: source(),
            });
        }

        if default_template.is_none()
            && let Some(tid) = rule.default_template_id
            && let Some(tpl) = defaults
                .default_templates
                .iter()
                .find(|t| t.id == tid && !t.body.trim().is_empty())
        {
            default_template = Some(ResolvedSetting {
                value: tpl.clone(),
                source: source(),
            });
        }

        if persona.is_none()
            && let Some(ref pid) = rule.persona_id
            && let Some(p) = defaults.personas.iter().find(|p| p.id == *pid)
        {
            persona = Some(ResolvedSetting {
                value: p.clone(),
                source: source(),
            });
        }

        if system_prompt.is_none()
            && let Some(sid) = rule.system_prompt_id
            && let Some(sp) = defaults.system_prompts.iter().find(|p| p.id == sid)
        {
            system_prompt = Some(ResolvedSetting {
                value: sp.clone(),
                source: source(),
            });
        }

        if prompt_template.is_none()
            && let Some(ptid) = rule.prompt_template_id
            && let Some(pt) = defaults.prompt_templates.iter().find(|t| t.id == ptid)
        {
            prompt_template = Some(ResolvedSetting {
                value: pt.clone(),
                source: source(),
            });
        }

        if include_style_examples.is_none()
            && let Some(inc) = rule.include_style_examples
        {
            include_style_examples = Some(ResolvedSetting {
                value: inc,
                source: source(),
            });
        }

        if price_position_pct.is_none()
            && let Some(pct) = rule.price_position_pct
        {
            price_position_pct = Some(ResolvedSetting {
                value: pct.min(PRICE_POSITION_PCT_MAX),
                source: source(),
            });
        }

        if extra_days.is_none()
            && let Some(days) = rule.extra_days
        {
            extra_days = Some(ResolvedSetting {
                value: days.min(EXTRA_DAYS_MAX),
                source: source(),
            });
        }

        if auto_submit.is_none()
            && let Some(sub) = rule.auto_submit
        {
            auto_submit = Some(ResolvedSetting {
                value: sub,
                source: source(),
            });
        }

        if !defaults.app_apply_override_rules
            && app_apply_auto_submit.is_none()
            && let Some(sub) = rule.app_apply_auto_submit
        {
            app_apply_auto_submit = Some(ResolvedSetting {
                value: sub,
                source: source(),
            });
        }

        if !defaults.notification_apply_override_rules
            && notification_apply_auto_submit.is_none()
            && let Some(sub) = rule.notification_apply_auto_submit
        {
            notification_apply_auto_submit = Some(ResolvedSetting {
                value: sub,
                source: source(),
            });
        }

        if auto_apply_on_arrival.is_none()
            && let Some(arr) = rule.auto_apply_on_arrival
        {
            auto_apply_on_arrival = Some(ResolvedSetting {
                value: arr,
                source: source(),
            });
        }
    }

    let clamped_pricing = defaults.prefill_pricing.clamped();

    let apply_action = apply_action.unwrap_or(ResolvedSetting {
        value: defaults.default_apply_action,
        source: ApplySettingSource::GlobalDefault,
    });
    let app_apply_action = if defaults.app_apply_override_rules {
        ResolvedSetting {
            value: defaults.app_apply_action,
            source: ApplySettingSource::GlobalOverride,
        }
    } else {
        app_apply_action.unwrap_or(ResolvedSetting {
            value: defaults.app_apply_action,
            source: ApplySettingSource::GlobalDefault,
        })
    };
    let notification_apply_action = if defaults.notification_apply_override_rules {
        ResolvedSetting {
            value: defaults.notification_apply_action,
            source: ApplySettingSource::GlobalOverride,
        }
    } else {
        notification_apply_action.unwrap_or(ResolvedSetting {
            value: defaults.notification_apply_action,
            source: ApplySettingSource::GlobalDefault,
        })
    };
    let auto_submit = auto_submit.unwrap_or(ResolvedSetting {
        value: defaults.auto_submit_mode == AutoSubmitMode::DefaultOn,
        source: ApplySettingSource::GlobalDefault,
    });
    let app_apply_auto_submit = if defaults.app_apply_override_rules {
        ResolvedSetting {
            value: defaults.app_apply_auto_submit,
            source: ApplySettingSource::GlobalOverride,
        }
    } else {
        app_apply_auto_submit.unwrap_or(ResolvedSetting {
            value: defaults.app_apply_auto_submit,
            source: ApplySettingSource::GlobalDefault,
        })
    };
    let notification_apply_auto_submit = if defaults.notification_apply_override_rules {
        ResolvedSetting {
            value: defaults.notification_apply_auto_submit,
            source: ApplySettingSource::GlobalOverride,
        }
    } else {
        notification_apply_auto_submit.unwrap_or(ResolvedSetting {
            value: defaults.notification_apply_auto_submit,
            source: ApplySettingSource::GlobalDefault,
        })
    };
    let auto_apply_on_arrival = auto_apply_on_arrival.unwrap_or(ResolvedSetting {
        value: false,
        source: ApplySettingSource::GlobalDefault,
    });
    let default_template = default_template.or_else(|| {
        resolve_default_template_fallback(
            defaults.default_templates,
            ctx.job.platform,
            ctx.job.category.as_deref(),
        )
    });
    let persona =
        persona.or_else(|| resolve_persona_fallback(defaults.personas, ctx.detected_language));
    let system_prompt = system_prompt.or_else(|| {
        defaults
            .system_prompts
            .iter()
            .find(|p| p.is_default)
            .or_else(|| defaults.system_prompts.first())
            .cloned()
            .map(|value| ResolvedSetting {
                value,
                source: ApplySettingSource::GlobalDefault,
            })
    });
    let prompt_template = prompt_template.or_else(|| {
        defaults
            .last_used_prompt_template_id
            .and_then(|tid| defaults.prompt_templates.iter().find(|t| t.id == tid))
            .or_else(|| defaults.prompt_templates.first())
            .cloned()
            .map(|value| ResolvedSetting {
                value,
                source: ApplySettingSource::GlobalDefault,
            })
    });
    let include_style_examples = include_style_examples.unwrap_or(ResolvedSetting {
        value: defaults.default_include_style_examples,
        source: ApplySettingSource::GlobalDefault,
    });
    let price_position_pct = price_position_pct.unwrap_or(ResolvedSetting {
        value: clamped_pricing.price_position_pct,
        source: ApplySettingSource::GlobalDefault,
    });
    let extra_days = extra_days.unwrap_or(ResolvedSetting {
        value: clamped_pricing.extra_days,
        source: ApplySettingSource::GlobalDefault,
    });

    let winning_rules = collect_distinct_rules(
        [
            Some(&apply_action.source),
            Some(&app_apply_action.source),
            Some(&notification_apply_action.source),
            Some(&auto_submit.source),
            Some(&app_apply_auto_submit.source),
            Some(&notification_apply_auto_submit.source),
            Some(&auto_apply_on_arrival.source),
            default_template.as_ref().map(|r| &r.source),
            persona.as_ref().map(|r| &r.source),
            system_prompt.as_ref().map(|r| &r.source),
            prompt_template.as_ref().map(|r| &r.source),
            Some(&include_style_examples.source),
            Some(&price_position_pct.source),
            Some(&extra_days.source),
        ],
        &matched_rules,
    );

    ResolvedApplySettings {
        detected_language: ctx.detected_language,
        matched_rules,
        winning_rules,
        apply_action,
        app_apply_action,
        notification_apply_action,
        auto_submit,
        app_apply_auto_submit,
        notification_apply_auto_submit,
        auto_apply_on_arrival,
        default_template,
        persona,
        system_prompt,
        prompt_template,
        include_style_examples,
        price_position_pct,
        extra_days,
    }
}

/// Shared reusable-draft selector used by app **Apply** and notification **Prefill** (`#63`).
///
/// Picks the highest-priority non-blank saved draft for `(job_id, platform, external_job_id)`:
/// - Status priority: `queued` -> `final` -> `draft` (ignores `prefilled`, `failed`, `expired`,
///   `superseded`, `archived`).
/// - Direct `job_id` match ahead of `(job_id IS NULL AND platform AND external_job_id)`.
/// - Tie-breaker: newest `updated_at DESC, id DESC`.
pub fn select_reusable_draft_for_job<'a>(
    drafts: &'a [ProposalDraft],
    job_id: i64,
    platform: Platform,
    external_job_id: &str,
) -> Option<&'a ProposalDraft> {
    let status_rank = |st: DraftStatus| -> Option<u8> {
        match st {
            DraftStatus::Queued => Some(0),
            DraftStatus::Final => Some(1),
            DraftStatus::Draft => Some(2),
            DraftStatus::Archived
            | DraftStatus::Prefilled
            | DraftStatus::Failed
            | DraftStatus::Expired
            | DraftStatus::Superseded => None,
        }
    };

    drafts
        .iter()
        .filter_map(|d| {
            let s_rank = status_rank(d.status)?;
            if d.draft_text.trim().is_empty() {
                return None;
            }
            let link_rank = if d.job_id == Some(job_id) {
                0u8
            } else if d.job_id.is_none()
                && d.platform == platform
                && d.external_job_id.as_deref() == Some(external_job_id)
            {
                1u8
            } else {
                return None;
            };
            Some((s_rank, link_rank, d))
        })
        .min_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| b.2.updated_at.cmp(&a.2.updated_at))
                .then_with(|| b.2.id.cmp(&a.2.id))
        })
        .map(|(_, _, d)| d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    fn ts() -> chrono::DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 28, 12, 0, 0).unwrap()
    }

    fn make_job(
        platform: Platform,
        title: &str,
        description: &str,
        category: Option<&str>,
        budget: Option<(f64, f64)>,
        offers: Option<u32>,
    ) -> ScrapedJob {
        ScrapedJob {
            platform,
            external_id: "501".into(),
            title: title.into(),
            description: description.into(),
            url: format!("https://{}/project/501", platform.host()),
            budget_min: budget.map(|(lo, _)| lo),
            budget_max: budget.map(|(_, hi)| hi),
            currency: Some("USD".into()),
            budget_raw: None,
            category: category.map(ToOwned::to_owned),
            skills: vec!["Rust".into(), "SQLite".into()],
            offers_count: offers,
            offers_count_is_lower_bound: false,
            project_type: Some(ProjectType::Fixed),
            renew_every: None,
            renew_raw: None,
            duration_raw: Some("7 أيام".into()),
            duration_days: Some(7),
            project_status: None,
            client_metrics_json: None,
            attachments_json: None,
            last_activity_at: None,
            agreed_price: None,
            agreed_duration_days: None,
            views_count: None,
            work_started_at: None,
            completed_at: None,
            category_id: None,
            posted_at: Some(ts()),
            posted_raw: None,
            scraped_at: ts(),
        }
    }

    fn make_defaults<'a>(
        default_templates: &'a [DefaultTemplate],
        personas: &'a [FreelancerPersona],
        system_prompts: &'a [SystemPrompt],
        prompt_templates: &'a [PromptTemplate],
    ) -> ApplyResolutionDefaults<'a> {
        ApplyResolutionDefaults {
            default_apply_action: ApplyAction::PrefillTemplate,
            app_apply_action: ApplyAction::PrefillTemplate,
            notification_apply_action: ApplyAction::PrefillTemplate,
            app_apply_auto_submit: false,
            notification_apply_auto_submit: false,
            app_apply_override_rules: false,
            notification_apply_override_rules: false,
            auto_submit_mode: AutoSubmitMode::Off,
            default_templates,
            personas,
            system_prompts,
            prompt_templates,
            last_used_prompt_template_id: None,
            default_include_style_examples: false,
            prefill_pricing: PrefillPricingConfig {
                price_position_pct: 20,
                extra_days: 2,
            },
        }
    }

    fn sample_templates() -> Vec<DefaultTemplate> {
        vec![
            DefaultTemplate {
                id: 1,
                name: "Global Default".into(),
                category: None,
                normalized_category: None,
                body: "Global template body".into(),
                is_default: true,
                updated_at: ts(),
            },
            DefaultTemplate {
                id: 2,
                name: "Dev Category".into(),
                category: Some("برمجة وتطوير".into()),
                normalized_category: Some("programming_development".into()),
                body: "Dev template body".into(),
                is_default: false,
                updated_at: ts(),
            },
            DefaultTemplate {
                id: 3,
                name: "VIP Rust".into(),
                category: None,
                normalized_category: None,
                body: "VIP Rust template body".into(),
                is_default: false,
                updated_at: ts(),
            },
        ]
    }

    fn sample_personas() -> Vec<FreelancerPersona> {
        vec![
            FreelancerPersona {
                id: "p-ar".into(),
                name: "Arabic Default".into(),
                experience: "Rust".into(),
                portfolio: String::new(),
                tone: "Direct".into(),
                language: PersonaLanguage::Ar,
                is_default: true,
                created_at: ts(),
                updated_at: ts(),
            },
            FreelancerPersona {
                id: "p-en".into(),
                name: "English Tech".into(),
                experience: "Systems".into(),
                portfolio: String::new(),
                tone: "Concise".into(),
                language: PersonaLanguage::En,
                is_default: false,
                created_at: ts(),
                updated_at: ts(),
            },
            FreelancerPersona {
                id: "p-vip".into(),
                name: "VIP Consultant".into(),
                experience: "Architecture".into(),
                portfolio: String::new(),
                tone: "Executive".into(),
                language: PersonaLanguage::En,
                is_default: false,
                created_at: ts(),
                updated_at: ts(),
            },
        ]
    }

    fn sample_system_prompts() -> Vec<SystemPrompt> {
        vec![
            SystemPrompt {
                id: 10,
                name: "Default Sys".into(),
                prompt_text: "Default system".into(),
                is_default: true,
                updated_at: ts(),
            },
            SystemPrompt {
                id: 11,
                name: "Concise Sys".into(),
                prompt_text: "Be extra brief".into(),
                is_default: false,
                updated_at: ts(),
            },
        ]
    }

    fn sample_prompt_templates() -> Vec<PromptTemplate> {
        vec![
            PromptTemplate {
                id: 20,
                name: "Standard Prompt".into(),
                category: None,
                body: "{title}".into(),
                system_prompt_id: None,
                updated_at: ts(),
            },
            PromptTemplate {
                id: 21,
                name: "Questions Prompt".into(),
                category: None,
                body: "Questions for {title}".into(),
                system_prompt_id: None,
                updated_at: ts(),
            },
        ]
    }

    #[test]
    fn condition_matching_covers_all_criteria_including_language_score_and_filter_profile() {
        let ar_job = make_job(
            Platform::Mostaql,
            "تطوير واجهة برمجية بلغة Rust",
            "نحتاج مطور باك اند لبناء خدمة سريعة مع SQLite",
            Some("برمجة، تطوير المواقع والتطبيقات"),
            Some((250.0, 500.0)),
            Some(4),
        );
        let ctx = ApplyRuleMatchContext::from_job(&ar_job, Some(84), &[7, 12]);
        assert_eq!(ctx.detected_language, PersonaLanguage::Ar);

        // Full matching rule with every condition populated.
        let full = ApplyRule {
            id: 1,
            name: "Full match".into(),
            enabled: true,
            platforms: vec![Platform::Mostaql],
            categories: vec![JobCategory::ProgrammingDevelopment],
            project_type_filter: Some(ProjectType::Fixed),
            include_keywords: vec!["rust".into(), "باك اند".into()],
            include_mode: KeywordMode::All,
            exclude_keywords: vec!["wordpress".into()],
            language: Some(PersonaLanguage::Ar),
            min_budget: Some(200.0),
            max_budget: Some(400.0),
            max_offers: Some(5),
            min_score: Some(80),
            filter_profile_id: Some(7),
            ..ApplyRule::default()
        };
        assert!(apply_rule_matches(&full, &ctx));

        // Platform mismatch.
        let mut r = full.clone();
        r.platforms = vec![Platform::Kafiil];
        assert!(!apply_rule_matches(&r, &ctx));

        // Category mismatch.
        let mut r = full.clone();
        r.categories = vec![JobCategory::DesignVideoAudio];
        assert!(!apply_rule_matches(&r, &ctx));

        // Project type mismatch.
        let mut r = full.clone();
        r.project_type_filter = Some(ProjectType::Recurring);
        assert!(!apply_rule_matches(&r, &ctx));

        // Language mismatch.
        let mut r = full.clone();
        r.language = Some(PersonaLanguage::En);
        assert!(!apply_rule_matches(&r, &ctx));

        // Include mode All fails when one keyword missing, Any succeeds.
        let mut r = full.clone();
        r.include_keywords = vec!["rust".into(), "flutter".into()];
        r.include_mode = KeywordMode::All;
        assert!(!apply_rule_matches(&r, &ctx));
        r.include_mode = KeywordMode::Any;
        assert!(apply_rule_matches(&r, &ctx));

        // Exclude keyword disqualifies.
        let mut r = full.clone();
        r.exclude_keywords = vec!["sqlite".into()];
        assert!(!apply_rule_matches(&r, &ctx));

        // Budget range bounds & missing budget rejection.
        let mut r = full.clone();
        r.min_budget = Some(600.0);
        assert!(!apply_rule_matches(&r, &ctx));
        let mut r = full.clone();
        r.max_budget = Some(200.0);
        assert!(!apply_rule_matches(&r, &ctx));
        let mut no_budget = ar_job.clone();
        no_budget.budget_min = None;
        no_budget.budget_max = None;
        let ctx_no_budget = ApplyRuleMatchContext::from_job(&no_budget, Some(84), &[7]);
        assert!(!apply_rule_matches(&full, &ctx_no_budget));

        // Offers count, lower-bound cap (e.g. 5+), and missing offers rejection.
        let mut r = full.clone();
        r.max_offers = Some(3);
        assert!(!apply_rule_matches(&r, &ctx));
        let mut lb_job = ar_job.clone();
        lb_job.offers_count = Some(5);
        lb_job.offers_count_is_lower_bound = true;
        let ctx_lb = ApplyRuleMatchContext::from_job(&lb_job, Some(84), &[7]);
        assert!(!apply_rule_matches(&full, &ctx_lb));

        // Score threshold and missing score rejection.
        let mut r = full.clone();
        r.min_score = Some(85);
        assert!(!apply_rule_matches(&r, &ctx));
        let ctx_no_score = ApplyRuleMatchContext::from_job(&ar_job, None, &[7]);
        assert!(!apply_rule_matches(&full, &ctx_no_score));

        // Filter profile condition.
        let mut r = full.clone();
        r.filter_profile_id = Some(99);
        assert!(!apply_rule_matches(&r, &ctx));

        // Disabled rule never matches.
        let mut r = full.clone();
        r.enabled = false;
        assert!(!apply_rule_matches(&r, &ctx));
    }

    #[test]
    fn resolver_orders_by_sort_order_and_id_asc_stacks_fields_and_skips_disabled() {
        let tpls = sample_templates();
        let personas = sample_personas();
        let sys = sample_system_prompts();
        let pts = sample_prompt_templates();
        let defaults = make_defaults(&tpls, &personas, &sys, &pts);

        let en_job = make_job(
            Platform::Mostaql,
            "Build Rust Backend API",
            "Need a clean REST service in Rust and SQLite",
            Some("برمجة، تطوير المواقع والتطبيقات"),
            Some((300.0, 600.0)),
            Some(2),
        );
        let ctx = ApplyRuleMatchContext::from_job(&en_job, Some(90), &[5]);

        // Deliberately pass rules unsorted to verify `(sort_order ASC, id ASC)` tie-breaking:
        // - Disabled rule with sort_order=0 must be ignored.
        // - Rule id=2 (sort_order=10) beats rule id=5 (sort_order=10) on tie for `price_position_pct`,
        //   while rule id=5 still supplies `extra_days` and `system_prompt_id` (field-by-field stacking).
        // - Rule id=1 (sort_order=20) supplies `apply_action` and `include_style_examples`
        //   but cannot overwrite already-filled `price_position_pct`.
        let rules = vec![
            ApplyRule {
                id: 1,
                name: "Low Priority Composer".into(),
                enabled: true,
                sort_order: 20,
                apply_action: Some(ApplyAction::OpenPropose),
                include_style_examples: Some(true),
                price_position_pct: Some(100),
                ..ApplyRule::default()
            },
            ApplyRule {
                id: 9,
                name: "Disabled Top".into(),
                enabled: false,
                sort_order: 0,
                apply_action: Some(ApplyAction::PrefillTemplate),
                price_position_pct: Some(1),
                ..ApplyRule::default()
            },
            ApplyRule {
                id: 5,
                name: "Tie Loser Stacker".into(),
                enabled: true,
                sort_order: 10,
                price_position_pct: Some(95),
                extra_days: Some(5),
                system_prompt_id: Some(11),
                ..ApplyRule::default()
            },
            ApplyRule {
                id: 2,
                name: "Tie Winner Pricing".into(),
                enabled: true,
                sort_order: 10,
                price_position_pct: Some(75),
                default_template_id: Some(3),
                ..ApplyRule::default()
            },
        ];

        let resolved = resolve_apply_settings(&rules, &ctx, &defaults);
        assert_eq!(resolved.detected_language, PersonaLanguage::En);
        assert_eq!(
            resolved
                .matched_rules
                .iter()
                .map(|r| r.id)
                .collect::<Vec<_>>(),
            vec![2, 5, 1]
        );
        assert_eq!(resolved.price_position_pct.value, 75);
        assert_eq!(
            resolved.price_position_pct.source,
            ApplySettingSource::Rule {
                rule_id: 2,
                rule_name: "Tie Winner Pricing".into(),
            }
        );
        assert_eq!(resolved.default_template.as_ref().unwrap().value.id, 3);
        assert_eq!(resolved.extra_days.value, 5);
        assert_eq!(
            resolved.extra_days.source,
            ApplySettingSource::Rule {
                rule_id: 5,
                rule_name: "Tie Loser Stacker".into(),
            }
        );
        assert_eq!(resolved.system_prompt.as_ref().unwrap().value.id, 11);
        assert_eq!(resolved.apply_action.value, ApplyAction::OpenPropose);
        assert!(resolved.include_style_examples.value);
        // Unset fields fell back to language/global defaults:
        assert_eq!(resolved.persona.as_ref().unwrap().value.id, "p-en");
        assert_eq!(
            resolved.persona.as_ref().unwrap().source,
            ApplySettingSource::LanguageDefault
        );
        assert_eq!(resolved.prompt_template.as_ref().unwrap().value.id, 20);
        assert_eq!(
            resolved.prompt_template.as_ref().unwrap().source,
            ApplySettingSource::GlobalDefault
        );
        assert_eq!(
            resolved.summary_all(),
            "Rules: Tie Winner Pricing, Tie Loser Stacker, Low Priority Composer"
        );
    }

    #[test]
    fn resolver_falls_back_to_category_language_and_global_defaults() {
        let tpls = sample_templates();
        let personas = sample_personas();
        let sys = sample_system_prompts();
        let pts = sample_prompt_templates();
        let defaults = make_defaults(&tpls, &personas, &sys, &pts);

        // Programming job in English with zero rules:
        // - template falls back to category match (id=2)
        // - persona falls back to language match (p-en)
        // - everything else falls back to global defaults
        let en_dev = make_job(
            Platform::Mostaql,
            "Build Rust API",
            "Write backend service",
            Some("برمجة، تطوير المواقع والتطبيقات"),
            Some((100.0, 200.0)),
            Some(1),
        );
        let ctx = ApplyRuleMatchContext::from_job(&en_dev, None, &[]);
        let res = resolve_apply_settings(&[], &ctx, &defaults);
        assert!(res.matched_rules.is_empty());
        assert!(res.winning_rules.is_empty());
        assert_eq!(res.apply_action.value, ApplyAction::PrefillTemplate);
        assert_eq!(res.apply_action.source, ApplySettingSource::GlobalDefault);
        assert_eq!(res.default_template.as_ref().unwrap().value.id, 2);
        assert_eq!(
            res.default_template.as_ref().unwrap().source,
            ApplySettingSource::CategoryDefault
        );
        assert_eq!(res.persona.as_ref().unwrap().value.id, "p-en");
        assert_eq!(
            res.persona.as_ref().unwrap().source,
            ApplySettingSource::LanguageDefault
        );
        assert_eq!(res.price_position_pct.value, 20);
        assert_eq!(res.extra_days.value, 2);
        assert_eq!(res.summary_for_prefill(), "Defaults");
        assert_eq!(res.summary_for_composer(), "Defaults");

        // Uncategorized Arabic job falls back to global default template (id=1) and Arabic persona (p-ar).
        let ar_other = make_job(
            Platform::Khamsat,
            "تصميم عرض تقديمي",
            "مطلوب تصميم عرض احترافي",
            None,
            None,
            None,
        );
        let ctx_ar = ApplyRuleMatchContext::from_job(&ar_other, None, &[]);
        let res_ar = resolve_apply_settings(&[], &ctx_ar, &defaults);
        assert_eq!(res_ar.default_template.as_ref().unwrap().value.id, 1);
        assert_eq!(
            res_ar.default_template.as_ref().unwrap().source,
            ApplySettingSource::GlobalDefault
        );
        assert_eq!(res_ar.persona.as_ref().unwrap().value.id, "p-ar");
    }

    #[test]
    fn select_reusable_draft_prioritizes_queued_final_draft_and_ignores_terminal_or_blank() {
        let now = ts();
        let make_draft =
            |id: i64, job_id: Option<i64>, status: DraftStatus, text: &str| ProposalDraft {
                id,
                job_id,
                platform: Platform::Mostaql,
                external_job_id: Some("501".into()),
                system_prompt_id: None,
                template_id: None,
                prompt_template_id: None,
                draft_text: text.into(),
                model_name: None,
                execution_mode: None,
                provider: None,
                prompt_snapshot: None,
                suggested_bid: None,
                suggested_days: None,
                currency: None,
                request_id: None,
                error_reason: None,
                expires_at: None,
                user_edited: false,
                style_example_ids: vec![],
                linter_flags: vec![],
                persona_id: None,
                persona_name: None,
                status,
                created_at: now,
                updated_at: now,
            };

        let drafts = vec![
            make_draft(1, Some(10), DraftStatus::Prefilled, "Already sent"),
            make_draft(2, Some(10), DraftStatus::Draft, "   \n\t "),
            make_draft(3, None, DraftStatus::Draft, "External match draft"),
            make_draft(4, Some(10), DraftStatus::Draft, "Direct job draft"),
            make_draft(5, Some(10), DraftStatus::Final, "Final draft"),
            make_draft(6, None, DraftStatus::Queued, "Queued external draft"),
        ];
        assert_eq!(
            select_reusable_draft_for_job(&drafts, 10, Platform::Mostaql, "501").map(|d| d.id),
            Some(6)
        );
        assert_eq!(
            select_reusable_draft_for_job(&drafts[..5], 10, Platform::Mostaql, "501").map(|d| d.id),
            Some(5)
        );
        assert_eq!(
            select_reusable_draft_for_job(&drafts[..4], 10, Platform::Mostaql, "501").map(|d| d.id),
            Some(4)
        );
        assert_eq!(
            select_reusable_draft_for_job(&drafts[..3], 10, Platform::Mostaql, "501").map(|d| d.id),
            Some(3)
        );
        assert_eq!(
            select_reusable_draft_for_job(&drafts[..2], 10, Platform::Mostaql, "501"),
            None
        );
    }

    #[test]
    fn validate_apply_rule_rejects_invalid_bounds_and_normalizes_lists() {
        assert!(validate_apply_rule(&ApplyRule::default()).is_err());

        let mut bad_budget = ApplyRule {
            name: "Bad".into(),
            min_budget: Some(500.0),
            max_budget: Some(100.0),
            ..ApplyRule::default()
        };
        assert!(validate_apply_rule(&bad_budget).is_err());
        bad_budget.min_budget = None;
        bad_budget.max_budget = Some(-1.0);
        assert!(validate_apply_rule(&bad_budget).is_err());

        let bad_score = ApplyRule {
            name: "Bad Score".into(),
            min_score: Some(101),
            ..ApplyRule::default()
        };
        assert!(validate_apply_rule(&bad_score).is_err());

        let bad_pct = ApplyRule {
            name: "Bad Pct".into(),
            price_position_pct: Some(101),
            ..ApplyRule::default()
        };
        assert!(validate_apply_rule(&bad_pct).is_err());

        let bad_days = ApplyRule {
            name: "Bad Days".into(),
            extra_days: Some(91),
            ..ApplyRule::default()
        };
        assert!(validate_apply_rule(&bad_days).is_err());

        let ok = validate_apply_rule(&ApplyRule {
            name: "  Rust VIP  ".into(),
            platforms: vec![Platform::Mostaql, Platform::Mostaql],
            include_keywords: vec![" rust ".into(), "  ".into()],
            persona_id: Some("   ".into()),
            price_position_pct: Some(100),
            extra_days: Some(90),
            min_score: Some(80),
            ..ApplyRule::default()
        })
        .unwrap();
        assert_eq!(ok.name, "Rust VIP");
        assert_eq!(ok.platforms, vec![Platform::Mostaql]);
        assert_eq!(ok.include_keywords, vec!["rust"]);
        assert_eq!(ok.persona_id, None);
    }

    #[test]
    fn apply_action_supports_ai_generate_and_prefill_roundtrip_and_resolution() {
        assert_eq!(ApplyAction::ALL.len(), 3);
        for action in ApplyAction::ALL {
            assert_eq!(ApplyAction::from_str(action.as_str()).unwrap(), action);
            assert_eq!(ApplyAction::from_index(action.index()), action);
            let json = serde_json::to_string(&action).unwrap();
            assert_eq!(serde_json::from_str::<ApplyAction>(&json).unwrap(), action);
        }
        assert_eq!(
            ApplyAction::from_str("ai_generate_and_prefill").unwrap(),
            ApplyAction::AiGenerateAndPrefill
        );
        assert_eq!(
            ApplyAction::from_str("ai_prefill").unwrap(),
            ApplyAction::AiGenerateAndPrefill
        );
        assert_eq!(
            ApplyAction::AiGenerateAndPrefill.as_str(),
            "ai_generate_and_prefill"
        );
        assert_eq!(
            ApplyAction::AiGenerateAndPrefill.display_name(),
            "Propose with AI"
        );
        assert_eq!(
            ApplyAction::AiGenerateAndPrefill.short_label(),
            "Propose with AI"
        );

        // Verify rule stacking resolves AiGenerateAndPrefill along with persona, prompts, style & pricing.
        let tpls = sample_templates();
        let personas = sample_personas();
        let sys = sample_system_prompts();
        let pts = sample_prompt_templates();
        let defaults = make_defaults(&tpls, &personas, &sys, &pts);
        let en_job = make_job(
            Platform::Mostaql,
            "Build Rust API",
            "Need Rust service",
            Some("برمجة، تطوير المواقع والتطبيقات"),
            Some((400.0, 800.0)),
            Some(3),
        );
        let ctx = ApplyRuleMatchContext::from_job(&en_job, Some(88), &[]);
        let rules = vec![
            ApplyRule {
                id: 1,
                name: "AI VIP".into(),
                enabled: true,
                sort_order: 0,
                apply_action: Some(ApplyAction::AiGenerateAndPrefill),
                persona_id: Some("p-vip".into()),
                prompt_template_id: Some(21),
                price_position_pct: Some(70),
                ..ApplyRule::default()
            },
            ApplyRule {
                id: 2,
                name: "Lower Stack".into(),
                enabled: true,
                sort_order: 1,
                apply_action: Some(ApplyAction::OpenPropose),
                system_prompt_id: Some(11),
                include_style_examples: Some(true),
                extra_days: Some(4),
                ..ApplyRule::default()
            },
        ];
        let resolved = resolve_apply_settings(&rules, &ctx, &defaults);
        assert_eq!(
            resolved.apply_action.value,
            ApplyAction::AiGenerateAndPrefill
        );
        assert_eq!(resolved.persona.as_ref().unwrap().value.id, "p-vip");
        assert_eq!(resolved.system_prompt.as_ref().unwrap().value.id, 11);
        assert_eq!(resolved.prompt_template.as_ref().unwrap().value.id, 21);
        assert!(resolved.include_style_examples.value);
        assert_eq!(resolved.price_position_pct.value, 70);
        assert_eq!(resolved.extra_days.value, 4);
        assert_eq!(
            resolved.summary_for_composer(),
            "Rules: AI VIP, Lower Stack"
        );
    }

    #[test]
    fn auto_submit_mode_and_rule_stacking_respect_kill_switch_and_khamsat_gate() {
        let tpls = sample_templates();
        let personas = sample_personas();
        let sys = sample_system_prompts();
        let pts = sample_prompt_templates();
        let job = make_job(
            Platform::Mostaql,
            "Build Rust API",
            "Need Rust service",
            Some("برمجة، تطوير المواقع والتطبيقات"),
            Some((400.0, 800.0)),
            Some(3),
        );
        let ctx = ApplyRuleMatchContext::from_job(&job, Some(88), &[]);
        let rule_on = ApplyRule {
            id: 1,
            name: "Arm Mostaql".into(),
            enabled: true,
            sort_order: 0,
            auto_submit: Some(true),
            ..ApplyRule::default()
        };
        let rule_off = ApplyRule {
            id: 1,
            name: "Disarm".into(),
            enabled: true,
            sort_order: 0,
            auto_submit: Some(false),
            ..ApplyRule::default()
        };

        // 1. Global Off resolves unmatched auto_submit to false; explicit rule resolves true.
        let mut d = make_defaults(&tpls, &personas, &sys, &pts);
        d.auto_submit_mode = AutoSubmitMode::Off;
        let res_off = resolve_apply_settings(std::slice::from_ref(&rule_on), &ctx, &d);
        assert!(res_off.auto_submit.value);

        // 2. RulesOnly requires a rule with Some(true); unmatched jobs stay false.
        d.auto_submit_mode = AutoSubmitMode::RulesOnly;
        let res_unmatched = resolve_apply_settings(&[], &ctx, &d);
        assert!(!res_unmatched.auto_submit.value);
        let res_armed = resolve_apply_settings(std::slice::from_ref(&rule_on), &ctx, &d);
        assert!(res_armed.auto_submit.value);

        // 3. DefaultOn resolves unmatched true and lets Some(false) override it.
        d.auto_submit_mode = AutoSubmitMode::DefaultOn;
        let res_default_on = resolve_apply_settings(&[], &ctx, &d);
        assert!(res_default_on.auto_submit.value);
        let res_rule_off = resolve_apply_settings(&[rule_off], &ctx, &d);
        assert!(!res_rule_off.auto_submit.value);

        // 4. OpenPropose action is never armed by is_button_auto_submit_armed.
        assert!(!res_armed.is_button_auto_submit_armed(
            ApplyAction::OpenPropose,
            true,
            Platform::Mostaql,
            true,
            false
        ));
        assert!(!res_armed.is_button_auto_submit_armed(
            ApplyAction::PrefillTemplate,
            true,
            Platform::Khamsat,
            true,
            false
        ));
        assert!(res_armed.is_button_auto_submit_armed(
            ApplyAction::PrefillTemplate,
            true,
            Platform::Mostaql,
            true,
            false
        ));
    }

    #[test]
    fn button_override_rules_flags_bypass_only_that_button_rule_overrides() {
        let tpls = sample_templates();
        let personas = sample_personas();
        let sys = sample_system_prompts();
        let pts = sample_prompt_templates();
        let job = make_job(
            Platform::Mostaql,
            "Build Rust API",
            "Need Rust service",
            Some("برمجة، تطوير المواقع والتطبيقات"),
            Some((400.0, 800.0)),
            Some(3),
        );
        let ctx = ApplyRuleMatchContext::from_job(&job, Some(88), &[]);
        let rule = ApplyRule {
            id: 7,
            name: "Override Both".into(),
            enabled: true,
            sort_order: 0,
            app_apply_action: Some(ApplyAction::AiGenerateAndPrefill),
            app_apply_auto_submit: Some(true),
            notification_apply_action: Some(ApplyAction::OpenPropose),
            notification_apply_auto_submit: Some(true),
            extra_days: Some(5),
            ..ApplyRule::default()
        };
        let mut d = make_defaults(&tpls, &personas, &sys, &pts);
        d.app_apply_action = ApplyAction::PrefillTemplate;
        d.app_apply_auto_submit = false;
        d.app_apply_override_rules = true;
        d.notification_apply_action = ApplyAction::PrefillTemplate;
        d.notification_apply_auto_submit = false;
        d.notification_apply_override_rules = false;

        let res = resolve_apply_settings(&[rule], &ctx, &d);
        assert_eq!(res.app_apply_action.value, ApplyAction::PrefillTemplate);
        assert_eq!(
            res.app_apply_action.source,
            ApplySettingSource::GlobalOverride
        );
        assert!(!res.app_apply_auto_submit.value);
        assert_eq!(
            res.app_apply_auto_submit.source,
            ApplySettingSource::GlobalOverride
        );
        assert_eq!(
            res.notification_apply_action.value,
            ApplyAction::OpenPropose
        );
        assert!(matches!(
            res.notification_apply_action.source,
            ApplySettingSource::Rule { rule_id: 7, .. }
        ));
        assert!(res.notification_apply_auto_submit.value);
        assert_eq!(res.extra_days.value, 5);
    }

    #[test]
    fn auto_apply_on_arrival_defaults_off_and_stacks_explicit_overrides() {
        let tpls = sample_templates();
        let personas = sample_personas();
        let sys = sample_system_prompts();
        let pts = sample_prompt_templates();
        let job = make_job(
            Platform::Mostaql,
            "Build Rust API",
            "Need Rust service",
            Some("برمجة، تطوير المواقع والتطبيقات"),
            Some((400.0, 800.0)),
            Some(3),
        );
        let ctx = ApplyRuleMatchContext::from_job(&job, Some(88), &[]);
        let d = make_defaults(&tpls, &personas, &sys, &pts);

        // Unmatched always resolves false.
        let unmatched = resolve_apply_settings(&[], &ctx, &d);
        assert!(!unmatched.auto_apply_on_arrival.value);
        assert_eq!(
            unmatched.auto_apply_on_arrival.source,
            ApplySettingSource::GlobalDefault
        );

        // High-priority exclusion rule (Some(false)) blocks lower-priority enable rule (Some(true)).
        let exclude_rule = ApplyRule {
            id: 1,
            name: "Exclude high offers".into(),
            enabled: true,
            sort_order: 0,
            max_offers: Some(5),
            auto_apply_on_arrival: Some(false),
            ..ApplyRule::default()
        };
        let enable_rule = ApplyRule {
            id: 2,
            name: "Auto Rust".into(),
            enabled: true,
            sort_order: 1,
            auto_apply_on_arrival: Some(true),
            ..ApplyRule::default()
        };
        let excluded = resolve_apply_settings(&[exclude_rule, enable_rule.clone()], &ctx, &d);
        assert!(!excluded.auto_apply_on_arrival.value);

        // Enable rule resolves true with rule provenance.
        let enabled = resolve_apply_settings(&[enable_rule], &ctx, &d);
        assert!(enabled.auto_apply_on_arrival.value);
        assert!(matches!(
            enabled.auto_apply_on_arrival.source,
            ApplySettingSource::Rule { rule_id: 2, .. }
        ));
    }
}

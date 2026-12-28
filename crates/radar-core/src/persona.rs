use crate::proposal::sanitize_untrusted_text;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::str::FromStr;

/// Minimum allowed number of saved freelancer personas in `DesktopStore` (#31).
pub const PERSONA_MIN_COUNT: usize = 1;

/// Maximum allowed number of saved freelancer personas in `DesktopStore` (#31).
pub const PERSONA_MAX_COUNT: usize = 10;

/// Minimum Unicode scalar values in a trimmed persona name (#31).
pub const PERSONA_NAME_MIN_CHARS: usize = 1;

/// Maximum Unicode scalar values in a trimmed persona name (#31).
pub const PERSONA_NAME_MAX_CHARS: usize = 60;

/// Maximum Unicode scalar values in persona `experience` (#31).
pub const PERSONA_EXPERIENCE_MAX_CHARS: usize = 3_000;

/// Maximum Unicode scalar values in persona `portfolio` (#31).
pub const PERSONA_PORTFOLIO_MAX_CHARS: usize = 3_000;

/// Maximum Unicode scalar values in persona `tone` (#31).
pub const PERSONA_TONE_MAX_CHARS: usize = 500;

/// Default name used when seeding the initial persona row (#31).
pub const DEFAULT_PERSONA_NAME: &str = "Default";

/// Supported writing languages for a named freelancer persona (#31).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PersonaLanguage {
    #[default]
    Ar,
    En,
}

impl PersonaLanguage {
    pub const ALL: [PersonaLanguage; 2] = [PersonaLanguage::Ar, PersonaLanguage::En];

    pub fn as_str(self) -> &'static str {
        match self {
            PersonaLanguage::Ar => "ar",
            PersonaLanguage::En => "en",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            PersonaLanguage::Ar => "Arabic",
            PersonaLanguage::En => "English",
        }
    }
}

impl FromStr for PersonaLanguage {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "ar" => Ok(PersonaLanguage::Ar),
            "en" => Ok(PersonaLanguage::En),
            other => Err(format!(
                "unsupported persona language '{other}' (expected 'ar' or 'en')"
            )),
        }
    }
}

/// Named desktop-only freelancer writing persona (`freelancer_personas`, #31).
///
/// Only `experience`, `portfolio`, `tone`, and `language` are ever sent to LLMs;
/// `id`, `name`, `is_default`, and timestamps are strictly local metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FreelancerPersona {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub experience: String,
    #[serde(default)]
    pub portfolio: String,
    #[serde(default)]
    pub tone: String,
    #[serde(default)]
    pub language: PersonaLanguage,
    #[serde(default)]
    pub is_default: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Validated mutable fields for creating or updating a freelancer persona.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonaFields {
    pub name: String,
    pub experience: String,
    pub portfolio: String,
    pub tone: String,
    pub language: PersonaLanguage,
    pub is_default: bool,
}

/// Validates and trims `name`, `experience`, `portfolio`, and `tone` against `#31` bounds.
pub fn validate_persona_fields(
    name: &str,
    experience: &str,
    portfolio: &str,
    tone: &str,
) -> Result<(String, String, String, String), String> {
    let clean_name = name.trim();
    let name_len = clean_name.chars().count();
    if !(PERSONA_NAME_MIN_CHARS..=PERSONA_NAME_MAX_CHARS).contains(&name_len) {
        return Err(format!(
            "Persona name must be between {PERSONA_NAME_MIN_CHARS} and {PERSONA_NAME_MAX_CHARS} characters."
        ));
    }

    let clean_exp = experience.trim();
    if clean_exp.chars().count() > PERSONA_EXPERIENCE_MAX_CHARS {
        return Err(format!(
            "Experience must be at most {PERSONA_EXPERIENCE_MAX_CHARS} characters."
        ));
    }

    let clean_portfolio = portfolio.trim();
    if clean_portfolio.chars().count() > PERSONA_PORTFOLIO_MAX_CHARS {
        return Err(format!(
            "Portfolio must be at most {PERSONA_PORTFOLIO_MAX_CHARS} characters."
        ));
    }

    let clean_tone = tone.trim();
    if clean_tone.chars().count() > PERSONA_TONE_MAX_CHARS {
        return Err(format!(
            "Tone must be at most {PERSONA_TONE_MAX_CHARS} characters."
        ));
    }

    Ok((
        clean_name.to_string(),
        clean_exp.to_string(),
        clean_portfolio.to_string(),
        clean_tone.to_string(),
    ))
}

/// Validates a persona collection from `SettingsExport` (#31, #28):
/// - Count is `1..=10`.
/// - Every `id` is non-empty (trimmed) and unique.
/// - Every persona passes field-length checks and has a case-insensitively unique name.
/// - Exactly one row has `is_default == true`, matching `default_persona_id`.
pub fn validate_persona_export(
    personas: &[FreelancerPersona],
    default_persona_id: Option<&str>,
) -> Result<(), String> {
    if !(PERSONA_MIN_COUNT..=PERSONA_MAX_COUNT).contains(&personas.len()) {
        return Err(format!(
            "personas must contain between {PERSONA_MIN_COUNT} and {PERSONA_MAX_COUNT} entries (got {})",
            personas.len()
        ));
    }

    let default_id = default_persona_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            "default_persona_id is required and must match the default persona".to_string()
        })?;

    let mut seen_ids = HashSet::with_capacity(personas.len());
    let mut seen_names = HashSet::with_capacity(personas.len());
    let mut default_matches: Vec<&str> = Vec::new();

    for p in personas {
        let id = p.id.trim();
        if id.is_empty() {
            return Err("persona id must not be empty".to_string());
        }
        if !seen_ids.insert(id) {
            return Err(format!("duplicate persona id '{id}' in import file"));
        }
        let (clean_name, _, _, _) =
            validate_persona_fields(&p.name, &p.experience, &p.portfolio, &p.tone)?;
        if !seen_names.insert(clean_name.to_lowercase()) {
            return Err(format!(
                "duplicate persona name '{clean_name}' in import file (names are unique case-insensitively)"
            ));
        }
        if p.is_default {
            default_matches.push(id);
        }
    }

    if default_matches.len() != 1 {
        return Err(format!(
            "exactly one persona must be marked default (found {})",
            default_matches.len()
        ));
    }
    if default_matches[0] != default_id {
        return Err(format!(
            "default_persona_id '{default_id}' does not match the default persona '{}'",
            default_matches[0]
        ));
    }

    Ok(())
}

/// Formats ONLY the four drafting fields (`language`, `experience`, `portfolio`, `tone`)
/// for outgoing LLM prompt construction (#31 privacy contract).
///
/// Strictly omits `id`, `name`, `is_default`, timestamps, unused personas, and any deprecated `bio`.
pub fn format_persona_prompt_block(persona: &FreelancerPersona) -> String {
    let mut lines = vec![
        "Freelancer persona:".to_string(),
        format!(
            "Language: {} ({})",
            persona.language.display_name(),
            persona.language.as_str()
        ),
    ];

    let exp = sanitize_untrusted_text(&persona.experience);
    if !exp.is_empty() {
        lines.push(format!("Experience:\n{exp}"));
    }

    let portfolio = sanitize_untrusted_text(&persona.portfolio);
    if !portfolio.is_empty() {
        lines.push(format!("Portfolio:\n{portfolio}"));
    }

    let tone = sanitize_untrusted_text(&persona.tone);
    if !tone.is_empty() {
        lines.push(format!("Tone:\n{tone}"));
    }

    lines.join("\n")
}

/// Returns the first valid persona language (`'ar'` or `'en'`) from a raw `preferred_languages`
/// value (JSON array or comma-separated string), defaulting to [`PersonaLanguage::Ar`].
pub fn seed_language_from_preferred(raw: Option<&str>) -> PersonaLanguage {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return PersonaLanguage::Ar;
    };
    if let Ok(items) = serde_json::from_str::<Vec<String>>(raw) {
        for item in items {
            if let Ok(lang) = item.parse::<PersonaLanguage>() {
                return lang;
            }
        }
        return PersonaLanguage::Ar;
    }
    for part in raw.split([',', ';', ' ']) {
        let token = part.trim();
        if let Ok(lang) = token.parse::<PersonaLanguage>() {
            return lang;
        }
    }
    PersonaLanguage::Ar
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Platform, ScrapedJob};
    use crate::proposal::render_prompt_with_examples_and_persona;
    use chrono::TimeZone;

    fn sample_persona(id: &str, name: &str, is_default: bool) -> FreelancerPersona {
        let now = Utc.with_ymd_and_hms(2026, 12, 25, 12, 0, 0).unwrap();
        FreelancerPersona {
            id: id.to_string(),
            name: name.to_string(),
            experience: "8 years building Rust backends and SQLite tooling.".to_string(),
            portfolio: "https://example.com/rust-work".to_string(),
            tone: "Concise, direct, and technical.".to_string(),
            language: PersonaLanguage::En,
            is_default,
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn validate_persona_fields_enforces_unicode_bounds() {
        assert!(validate_persona_fields("   ", "", "", "").is_err());
        assert!(validate_persona_fields(&"أ".repeat(61), "", "", "").is_err());
        assert!(validate_persona_fields(&"أ".repeat(60), "", "", "").is_ok());
        assert!(validate_persona_fields("Rust", &"x".repeat(3001), "", "").is_err());
        assert!(validate_persona_fields("Rust", "", &"x".repeat(3001), "").is_err());
        assert!(validate_persona_fields("Rust", "", "", &"x".repeat(501)).is_err());
        let (n, e, p, t) =
            validate_persona_fields("  Rust  ", "  exp  ", "  url  ", "  calm  ").unwrap();
        assert_eq!(
            (n.as_str(), e.as_str(), p.as_str(), t.as_str()),
            ("Rust", "exp", "url", "calm")
        );
    }

    #[test]
    fn validate_persona_export_checks_count_duplicates_and_default() {
        let p1 = sample_persona("11111111-1111-4111-8111-111111111111", "Rust", true);
        let p2 = sample_persona("22222222-2222-4222-8222-222222222222", "Extensions", false);
        assert!(validate_persona_export(&[], None).is_err());
        assert!(validate_persona_export(&[p1.clone(), p2.clone()], Some(&p1.id)).is_ok());
        assert!(validate_persona_export(&[p1.clone(), p2.clone()], Some(&p2.id)).is_err());

        let mut dup_name = p2.clone();
        dup_name.name = "rust".to_string();
        assert!(validate_persona_export(&[p1.clone(), dup_name], Some(&p1.id)).is_err());

        let mut two_defaults = p2.clone();
        two_defaults.is_default = true;
        assert!(validate_persona_export(&[p1.clone(), two_defaults], Some(&p1.id)).is_err());

        let eleven: Vec<FreelancerPersona> = (0..11)
            .map(|i| sample_persona(&format!("id-{i}"), &format!("P{i}"), i == 0))
            .collect();
        assert!(validate_persona_export(&eleven, Some("id-0")).is_err());
    }

    #[test]
    fn prompt_block_strictly_omits_id_name_and_inactive_personas() {
        let now = Utc.with_ymd_and_hms(2026, 12, 25, 12, 0, 0).unwrap();
        let active = FreelancerPersona {
            id: "secret-uuid-active-999".to_string(),
            name: "INTERNAL_ACTIVE_PERSONA_LABEL".to_string(),
            experience: "Built high-throughput Rust APIs.".to_string(),
            portfolio: "https://portfolio.example/rust".to_string(),
            tone: "Direct and calm.".to_string(),
            language: PersonaLanguage::En,
            is_default: true,
            created_at: now,
            updated_at: now,
        };
        let unused = FreelancerPersona {
            id: "secret-uuid-unused-888".to_string(),
            name: "UNUSED_OTHER_PERSONA".to_string(),
            experience: "LEGACY_BIO_OR_OTHER_EXPERIENCE".to_string(),
            portfolio: "https://portfolio.example/other".to_string(),
            tone: "Verbose.".to_string(),
            language: PersonaLanguage::Ar,
            is_default: false,
            created_at: now,
            updated_at: now,
        };
        let job = ScrapedJob {
            platform: Platform::Mostaql,
            external_id: "55".into(),
            title: "Rust Backend".into(),
            description: "Build API".into(),
            url: "https://mostaql.com/project/55".into(),
            budget_min: Some(200.0),
            budget_max: Some(400.0),
            currency: Some("USD".into()),
            budget_raw: None,
            category: None,
            skills: vec!["Rust".into()],
            offers_count: Some(2),
            offers_count_is_lower_bound: false,
            project_type: None,
            renew_every: None,
            renew_raw: None,
            duration_raw: None,
            duration_days: None,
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
            posted_at: Some(now),
            posted_raw: None,
            scraped_at: now,
        };

        let rendered = render_prompt_with_examples_and_persona(
            "System instructions.",
            "{title}",
            &job,
            &[],
            Some(&active),
        );
        let clip = rendered.format_for_clipboard();
        assert!(clip.contains("Language: English (en)"));
        assert!(clip.contains("Built high-throughput Rust APIs."));
        assert!(clip.contains("https://portfolio.example/rust"));
        assert!(clip.contains("Direct and calm."));

        assert!(!clip.contains(&active.id));
        assert!(!clip.contains(&active.name));
        assert!(!clip.contains(&unused.id));
        assert!(!clip.contains(&unused.name));
        assert!(!clip.contains(&unused.experience));
    }

    #[test]
    fn seed_language_handles_json_csv_and_missing() {
        assert_eq!(seed_language_from_preferred(None), PersonaLanguage::Ar);
        assert_eq!(seed_language_from_preferred(Some("")), PersonaLanguage::Ar);
        assert_eq!(
            seed_language_from_preferred(Some(r#"["en","ar"]"#)),
            PersonaLanguage::En
        );
        assert_eq!(
            seed_language_from_preferred(Some("fr, en")),
            PersonaLanguage::En
        );
        assert_eq!(
            seed_language_from_preferred(Some("de")),
            PersonaLanguage::Ar
        );
    }
}

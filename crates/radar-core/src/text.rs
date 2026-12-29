use crate::model::{MetricValue, ProjectStatus, ProjectType, RenewalPeriod};
use chrono::{DateTime, Duration, Utc};
use regex::Regex;
use std::sync::LazyLock;

static BUDGET_RANGE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(\d+(?:\.\d+)?)\s*(?:[-–—]|إلى|الى|to)\s*(\d+(?:\.\d+)?)")
        .expect("valid budget range regex")
});
static BUDGET_SINGLE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d+(?:\.\d+)?)").expect("valid single budget regex"));
static OFFERS_NUM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d+)").expect("valid offers number regex"));
static EN_REL_PART_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(a|an|\d+)\s*(seconds?|secs?|s|months?|mos?|minutes?|mins?|m|hours?|hrs?|h|days?|d|weeks?|wks?|w|years?|yrs?|y)(?:\s*,\s*|\s+and\s+|\s+|$)",
    )
    .expect("valid english relative time regex")
});
static AR_REL_NUM_PART_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(\d+)\s*(ثانيه|ثوان|ثواني|دقيقه|دقائق|ساعه|ساعات|يوم|ايام|اسبوع|اسابيع|شهر|اشهر|شهور|سنه|سنوات|سنين|عام|اعوام|ث|د|س)(?:\s+واحد[ه]?|\s+|$)",
    )
    .expect("valid arabic numeric relative time regex")
});
static AR_REL_WORD_PART_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(ساعه الا ربع|ربع ساعه|ثلث ساعه|نصف ساعه|نص ساعه|ثانيتين|ثانيتان|ثانيه واحده|ثانيه|دقيقتين|دقيقتان|دقيقه واحده|دقيقه|ساعتين|ساعتان|ساعه واحده|ساعه|يومين|يومان|يوم واحد|يوم|اسبوعين|اسبوعان|اسبوع واحد|اسبوع|شهرين|شهران|شهر واحد|شهر|سنتين|سنتان|سنه واحده|سنه|عامين|عامان|عام واحد|عام|نصف|نص|ربع|ثلث)(?:\s+|$)",
    )
    .expect("valid arabic word relative time regex")
});

const MAX_RELATIVE_SECS: i64 = 100 * 365 * 86_400;

/// Maps Eastern Arabic (`٠-٩`) and Persian (`۰-۹`) digits to ASCII `0-9`.
pub fn fold_digits(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        let mapped = match ch {
            '\u{0660}'..='\u{0669}' => {
                char::from_u32('0' as u32 + (ch as u32 - 0x0660)).unwrap_or(ch)
            }
            '\u{06F0}'..='\u{06F9}' => {
                char::from_u32('0' as u32 + (ch as u32 - 0x06F0)).unwrap_or(ch)
            }
            '\u{066B}' => '.',
            '\u{066C}' => ',',
            other => other,
        };
        out.push(mapped);
    }
    out
}

/// Case-insensitive Arabic/English text normalization for deterministic keyword and tag matching:
/// - Strips Arabic diacritics/harakat (`U+064B..=U+065F`, `U+0670`) and tatweel (`U+0640`)
/// - Strips zero-width/bidi formatting marks
/// - Unifies alef/hamza variants (`أإآٱ` -> `ا`, `ؤ` -> `و`, `ئ` -> `ي`)
/// - Unifies teh marbuta (`ة` -> `ه`) and alef maksura (`ى` -> `ي`)
/// - Folds Arabic/Persian digits to ASCII `0-9`
/// - Lowercases and collapses whitespace runs to single ASCII space
pub fn normalize_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    normalize_text_into(input, &mut out);
    out
}

/// Appends normalized text directly into `out`, optionally separated by a single space
/// when `out` is already non-empty.
pub(crate) fn normalize_text_into(input: &str, out: &mut String) {
    let mut prev_space = out.is_empty() || out.ends_with(' ');

    for ch in input.chars() {
        match ch {
            // Arabic diacritics / tashkeel / tatweel
            '\u{064B}'..='\u{065F}' | '\u{0670}' | '\u{0640}' => continue,
            // Zero-width and bidi isolation characters
            '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' => continue,
            c if c.is_whitespace() => {
                if !prev_space {
                    out.push(' ');
                    prev_space = true;
                }
            }
            c => {
                prev_space = false;
                let normalized = match c {
                    'أ' | 'إ' | 'آ' | 'ٱ' => 'ا',
                    'ؤ' => 'و',
                    'ئ' => 'ي',
                    'ة' => 'ه',
                    'ى' => 'ي',
                    '\u{0660}'..='\u{0669}' => {
                        char::from_u32('0' as u32 + (c as u32 - 0x0660)).unwrap_or(c)
                    }
                    '\u{06F0}'..='\u{06F9}' => {
                        char::from_u32('0' as u32 + (c as u32 - 0x06F0)).unwrap_or(c)
                    }
                    other => other,
                };
                if normalized.is_ascii() {
                    out.push(normalized.to_ascii_lowercase());
                } else {
                    for lc in normalized.to_lowercase() {
                        out.push(lc);
                    }
                }
            }
        }
    }

    if out.ends_with(' ') {
        out.pop();
    }
}

/// Cleans extracted HTML text for display/storage while preserving Arabic/English wording
/// and collapsing excessive whitespace.
pub fn clean_display_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_space = true;
    for ch in input.chars() {
        match ch {
            '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' => continue,
            c if c.is_whitespace() => {
                if !prev_space {
                    out.push(' ');
                    prev_space = true;
                }
            }
            c => {
                out.push(c);
                prev_space = false;
            }
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

static DURATION_NUM_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(\d+)\s*(يومين|يومان|يوم|يوما|ايام|اسبوعين|اسبوعان|اسبوع|اسبوعا|اسابيع|شهرين|شهران|شهر|شهرا|اشهر|شهور|days?|d|weeks?|wks?|w|months?|mos?)$",
    )
    .expect("valid duration regex")
});
static PERCENT_NUM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d+(?:\.\d+)?)").expect("valid percent regex"));

/// Structured result of parsing a raw marketplace budget string (#24).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParsedBudget {
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub currency: Option<String>,
    pub raw: Option<String>,
}

fn is_unlisted_budget_placeholder(norm: &str) -> bool {
    matches!(
        norm,
        "" | "-"
            | "—"
            | "–"
            | "n/a"
            | "na"
            | "none"
            | "unlisted"
            | "not specified"
            | "tbd"
            | "غير محدد"
            | "غير محدده"
            | "غير معروف"
            | "بالاتفاق"
            | "حسب الاتفاق"
    )
}

fn has_word_token(haystack: &str, token: &str) -> bool {
    haystack
        .split(|c: char| !c.is_alphanumeric() && c != '.')
        .any(|part| part == token)
}

fn detect_currency(raw_folded: &str, norm: &str) -> Option<&'static str> {
    // Check explicit non-USD currencies first so compound symbols like `A$`/`C$` never
    // accidentally misclassify as USD.
    if raw_folded.contains('€') || norm.contains("يورو") || has_word_token(norm, "eur") {
        return Some("EUR");
    }
    if raw_folded.contains('£')
        || norm.contains("جنيه استرليني")
        || norm.contains("استرليني")
        || has_word_token(norm, "gbp")
    {
        return Some("GBP");
    }
    if norm.contains("ريال سعودي")
        || norm.contains("ر.س")
        || has_word_token(norm, "sar")
        || has_word_token(norm, "sr")
        || has_word_token(norm, "رس")
    {
        return Some("SAR");
    }
    if norm.contains("ريال قطري") || norm.contains("ر.ق") || has_word_token(norm, "qar") {
        return Some("QAR");
    }
    if norm.contains("ريال عماني") || norm.contains("ر.ع") || has_word_token(norm, "omr")
    {
        return Some("OMR");
    }
    if norm.contains("جنيه مصري") || norm.contains("ج.م") || has_word_token(norm, "egp") {
        return Some("EGP");
    }
    if norm.contains("درهم اماراتي") || raw_folded.contains("د.إ") || has_word_token(norm, "aed")
    {
        return Some("AED");
    }
    if norm.contains("درهم مغربي") || norm.contains("د.م") || has_word_token(norm, "mad")
    {
        return Some("MAD");
    }
    if norm.contains("دينار كويتي") || norm.contains("د.ك") || has_word_token(norm, "kwd")
    {
        return Some("KWD");
    }
    if norm.contains("دينار اردني") || raw_folded.contains("د.أ") || has_word_token(norm, "jod")
    {
        return Some("JOD");
    }
    if norm.contains("دينار بحريني") || norm.contains("د.ب") || has_word_token(norm, "bhd")
    {
        return Some("BHD");
    }
    if norm.contains("دينار تونسي") || norm.contains("د.ت") || has_word_token(norm, "tnd")
    {
        return Some("TND");
    }
    if norm.contains("دينار جزائري") || norm.contains("د.ج") || has_word_token(norm, "dzd")
    {
        return Some("DZD");
    }
    if raw_folded.contains('₺') || norm.contains("ليره تركيه") || has_word_token(norm, "try")
    {
        return Some("TRY");
    }
    if has_word_token(norm, "جنيه") {
        return Some("EGP");
    }
    if has_word_token(norm, "ريال") {
        return Some("SAR");
    }
    if has_word_token(norm, "درهم") {
        return Some("AED");
    }
    if raw_folded.contains("ca$") || raw_folded.contains("c$") || has_word_token(norm, "cad") {
        return Some("CAD");
    }
    if raw_folded.contains("au$") || raw_folded.contains("a$") || has_word_token(norm, "aud") {
        return Some("AUD");
    }
    if raw_folded.contains('$') || has_word_token(norm, "usd") || norm.contains("دولار") {
        return Some("USD");
    }
    None
}

/// Parses structured budget bounds and preserves `budget_raw` + recognized ISO currency code
/// for non-USD budgets without ever inventing exchange rates.
pub fn parse_budget_details(raw: &str) -> ParsedBudget {
    let cleaned_raw = clean_display_text(raw);
    if cleaned_raw.is_empty() {
        return ParsedBudget::default();
    }
    let norm = normalize_text(&cleaned_raw);
    if is_unlisted_budget_placeholder(&norm) {
        return ParsedBudget::default();
    }

    // Fold digits, strip grouping commas, and lowercase ASCII in one allocation.
    let mut lower = String::with_capacity(cleaned_raw.len());
    for ch in cleaned_raw.chars() {
        match ch {
            ',' | '\u{066C}' => continue,
            '\u{066B}' => lower.push('.'),
            '\u{0660}'..='\u{0669}' => {
                lower.push(char::from_u32('0' as u32 + (ch as u32 - 0x0660)).unwrap_or(ch));
            }
            '\u{06F0}'..='\u{06F9}' => {
                lower.push(char::from_u32('0' as u32 + (ch as u32 - 0x06F0)).unwrap_or(ch));
            }
            c if c.is_ascii() => lower.push(c.to_ascii_lowercase()),
            c => {
                for lc in c.to_lowercase() {
                    lower.push(lc);
                }
            }
        }
    }
    let currency = detect_currency(&lower, &norm);

    if currency == Some("USD") {
        // Strip USD symbols/words in one pass so `$25 - $50` becomes `25 - 50` for range capture.
        let mut cleaned = String::with_capacity(lower.len());
        let bytes = lower.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let rest = &lower[i..];
            let skip = if rest.starts_with("us$") || rest.starts_with("usd") {
                3
            } else if rest.starts_with('$') {
                1
            } else if rest.starts_with("دولارات") {
                "دولارات".len()
            } else if rest.starts_with("دولار") {
                "دولار".len()
            } else {
                0
            };
            if skip > 0 {
                cleaned.push(' ');
                i += skip;
            } else {
                let ch = rest.chars().next().unwrap();
                cleaned.push(ch);
                i += ch.len_utf8();
            }
        }

        if let Some(caps) = BUDGET_RANGE_RE.captures(&cleaned)
            && let (Ok(a), Ok(b)) = (caps[1].parse::<f64>(), caps[2].parse::<f64>())
            && a.is_finite()
            && b.is_finite()
            && a > 0.0
            && b > 0.0
            && a < 1e9
            && b < 1e9
        {
            let (min_val, max_val) = if a <= b { (a, b) } else { (b, a) };
            return ParsedBudget {
                min: Some(min_val),
                max: Some(max_val),
                currency: Some("USD".to_string()),
                raw: Some(cleaned_raw),
            };
        }

        if let Some(caps) = BUDGET_SINGLE_RE.captures(&cleaned)
            && let Ok(val) = caps[1].parse::<f64>()
            && val.is_finite()
            && val > 0.0
            && val < 1e9
        {
            return ParsedBudget {
                min: Some(val),
                max: Some(val),
                currency: Some("USD".to_string()),
                raw: Some(cleaned_raw),
            };
        }
    }

    ParsedBudget {
        min: None,
        max: None,
        currency: currency.map(ToOwned::to_owned),
        raw: Some(cleaned_raw),
    }
}

/// Parses structured budget bounds from marketplace strings such as:
/// `$25 - $50`, `$50.00`, `10 - 25 $`, `$100`, `500 دولار`, `٢٥٠ - ٥٠٠ دولار`.
/// Non-USD budgets return `(None, None, Some(ISO))` so callers never compare them to USD thresholds.
pub fn parse_budget(raw: &str) -> (Option<f64>, Option<f64>, Option<String>) {
    let parsed = parse_budget_details(raw);
    (parsed.min, parsed.max, parsed.currency)
}

/// Deterministically parses fixed project durations into integer days (#24).
/// Folds Eastern Arabic and Persian digits, supports singular and Arabic dual forms
/// (`يومين`, `أسبوعين`, `شهرين`), and returns `None` for ranges (e.g. `1-3 أشهر`),
/// open-ended phrases (e.g. `أكثر من 3 أشهر`), or unrecognized text.
pub fn parse_duration_days(raw: &str) -> Option<u32> {
    let norm = normalize_text(raw);
    if norm.is_empty() {
        return None;
    }

    // Reject ranges and open-ended qualifiers.
    if norm.contains('-')
        || norm.contains('–')
        || norm.contains('—')
        || norm.contains('+')
        || norm.contains('>')
        || norm.contains('<')
        || norm.contains("اكثر من")
        || norm.contains("اقل من")
        || norm.contains("علي الاقل")
        || norm.contains("حوالي")
        || norm.contains("تقريبا")
        || norm.contains("الي ")
        || norm.contains(" الي")
        || norm.contains("to ")
        || norm.contains("more than")
        || norm.contains("less than")
        || norm.contains("at least")
        || norm.contains("up to")
        || norm.contains("over ")
        || norm.contains("under ")
        || norm.contains("about ")
        || norm.contains("around ")
        || norm.contains("approx")
        || norm.contains("او اكثر")
        || norm.contains("او اقل")
    {
        return None;
    }

    match norm.as_str() {
        "يوم" | "يوم واحد" | "a day" | "one day" | "day" => return Some(1),
        "يومين" | "يومان" => return Some(2),
        "اسبوع" | "اسبوع واحد" | "a week" | "one week" | "week" => return Some(7),
        "اسبوعين" | "اسبوعان" => return Some(14),
        "شهر" | "شهر واحد" | "a month" | "one month" | "month" => return Some(30),
        "شهرين" | "شهران" => return Some(60),
        _ => {}
    }

    if let Some(caps) = DURATION_NUM_RE.captures(&norm) {
        let count: u32 = caps[1].parse().ok()?;
        if count == 0 {
            return None;
        }
        let unit_days: u32 = match &caps[2] {
            "يوم" | "يوما" | "ايام" | "d" | "day" | "days" => 1,
            "يومين" | "يومان" if count == 2 => 1,
            "اسبوع" | "اسبوعا" | "اسابيع" | "w" | "wk" | "wks" | "week" | "weeks" => {
                7
            }
            "اسبوعين" | "اسبوعان" if count == 2 => 7,
            "شهر" | "شهرا" | "اشهر" | "شهور" | "mo" | "mos" | "month" | "months" => {
                30
            }
            "شهرين" | "شهران" if count == 2 => 30,
            _ => return None,
        };
        return count.checked_mul(unit_days);
    }

    None
}

/// Maps marketplace status labels (Arabic or English) to [`ProjectStatus`] (#18).
pub fn parse_project_status(raw: &str) -> ProjectStatus {
    let norm = normalize_text(raw);
    if norm.is_empty() {
        return ProjectStatus::Unknown;
    }
    if norm.contains("مفتوح") || norm.contains("تلقي العروض") || norm == "open" {
        ProjectStatus::Open
    } else if norm.contains("قيد التنفيذ")
        || norm.contains("مرحله التنفيذ")
        || norm == "in progress"
        || norm == "in_progress"
    {
        ProjectStatus::InProgress
    } else if norm.contains("مكتمل")
        || norm.contains("منجز")
        || norm.contains("الاستلام")
        || norm == "completed"
    {
        ProjectStatus::Completed
    } else if norm.contains("مغلق")
        || norm.contains("ملغي")
        || norm.contains("الغاء")
        || norm.contains("منتهي")
        || norm == "closed"
        || norm == "cancelled"
        || norm == "canceled"
        || norm == "expired"
    {
        ProjectStatus::Closed
    } else {
        ProjectStatus::Unknown
    }
}

/// Parses Mostaql contract type labels into [`ProjectType`] (#24).
pub fn parse_project_type_label(raw: &str) -> Option<ProjectType> {
    let norm = normalize_text(raw);
    if norm.is_empty() {
        return None;
    }
    if norm.contains("متجدد")
        || norm.contains("متكرر")
        || norm.contains("عقد دوري")
        || norm.contains("recurring")
        || norm.contains("retainer")
    {
        Some(ProjectType::Recurring)
    } else if norm.contains("ثابت") || norm.contains("مبلغ ثابت") || norm.contains("fixed")
    {
        Some(ProjectType::Fixed)
    } else {
        None
    }
}

/// Parses Mostaql recurring renewal cadence into [`RenewalPeriod`] (#24).
pub fn parse_renewal_period(raw: &str) -> Option<RenewalPeriod> {
    let norm = normalize_text(raw);
    if norm.is_empty() {
        return None;
    }
    // Match quarter first so "3 أشهر" is never misclassified as monthly.
    if norm.contains("3 اشهر")
        || norm.contains("3 شهور")
        || norm.contains("ثلاثه اشهر")
        || norm.contains("ثلاثه شهور")
        || norm.contains("ربع سنو")
        || norm.contains("quarter")
        || norm.contains("3 months")
    {
        Some(RenewalPeriod::Quarter)
    } else if norm.contains("اسبوع") || norm.contains("week") {
        Some(RenewalPeriod::Week)
    } else if norm.contains("شهر") || norm.contains("month") {
        Some(RenewalPeriod::Month)
    } else {
        None
    }
}

/// Parses an integer client metric with three-state semantics (`Value | NotCalculated | Missing`).
pub fn parse_metric_u32(raw: &str) -> MetricValue<u32> {
    let norm = normalize_text(raw);
    if norm.is_empty() {
        return MetricValue::Missing;
    }
    if norm.contains("لم يحسب") || norm.contains("غير محسوب") || norm.contains("not calculated")
    {
        return MetricValue::NotCalculated;
    }
    if let Some(caps) = OFFERS_NUM_RE.captures(&norm)
        && let Ok(n) = caps[1].parse::<u32>()
    {
        return MetricValue::Value(n);
    }
    MetricValue::Missing
}

/// Parses a percentage client metric (e.g. `"87%"` -> `Value(87.0)`) with three-state semantics.
pub fn parse_metric_percent(raw: &str) -> MetricValue<f64> {
    let norm = normalize_text(raw);
    if norm.is_empty() {
        return MetricValue::Missing;
    }
    if norm.contains("لم يحسب") || norm.contains("غير محسوب") || norm.contains("not calculated")
    {
        return MetricValue::NotCalculated;
    }
    if let Some(caps) = PERCENT_NUM_RE.captures(&norm)
        && let Ok(v) = caps[1].parse::<f64>()
        && v.is_finite()
        && (0.0..=100.0).contains(&v)
    {
        return MetricValue::Value(v);
    }
    MetricValue::Missing
}

/// Parses an Arabic or English calendar date (e.g. `"1 يناير 2025"`, `"15 مارس 2024"`,
/// `"January 1, 2025"`, `"2025-01-01"`) into midnight UTC.
pub fn parse_client_joined_date(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    let norm = normalize_text(trimmed)
        .replace([',', '،'], " ")
        .replace("كانون الثاني", "كانون_الثاني")
        .replace("تشرين الاول", "تشرين_الاول")
        .replace("تشرين الثاني", "تشرين_الثاني")
        .replace("كانون الاول", "كانون_الاول");
    if let Ok(date) = chrono::NaiveDate::parse_from_str(&norm, "%Y-%m-%d") {
        return date.and_hms_opt(0, 0, 0).map(|d| d.and_utc());
    }
    if let Ok(date) = chrono::NaiveDate::parse_from_str(&norm, "%Y/%m/%d") {
        return date.and_hms_opt(0, 0, 0).map(|d| d.and_utc());
    }
    if let Ok(date) = chrono::NaiveDate::parse_from_str(&norm, "%d/%m/%Y") {
        return date.and_hms_opt(0, 0, 0).map(|d| d.and_utc());
    }

    let tokens: Vec<&str> = norm.split_whitespace().collect();
    if tokens.len() < 3 {
        return None;
    }
    let month_for = |tok: &str| -> Option<u32> {
        match tok {
            "يناير" | "كانون_الثاني" | "january" | "jan" => Some(1),
            "فبراير" | "شباط" | "february" | "feb" => Some(2),
            "مارس" | "اذار" | "march" | "mar" => Some(3),
            "ابريل" | "نيسان" | "april" | "apr" => Some(4),
            "مايو" | "ايار" | "may" => Some(5),
            "يونيو" | "حزيران" | "june" | "jun" => Some(6),
            "يوليو" | "تموز" | "july" | "jul" => Some(7),
            "اغسطس" | "اب" | "august" | "aug" => Some(8),
            "سبتمبر" | "ايلول" | "september" | "sep" | "sept" => Some(9),
            "اكتوبر" | "تشرين_الاول" | "october" | "oct" => Some(10),
            "نوفمبر" | "تشرين_الثاني" | "november" | "nov" => Some(11),
            "ديسمبر" | "كانون_الاول" | "december" | "dec" => Some(12),
            _ => None,
        }
    };

    // Form 1: "<day> <month> <year>" (e.g. "1 يناير 2025")
    if let (Ok(day), Some(month), Ok(year)) = (
        tokens[0].parse::<u32>(),
        month_for(tokens[1]),
        tokens[2].parse::<i32>(),
    ) {
        return chrono::NaiveDate::from_ymd_opt(year, month, day)
            .and_then(|d| d.and_hms_opt(0, 0, 0))
            .map(|d| d.and_utc());
    }
    // Form 2: "<month> <day> <year>" (e.g. "january 1 2025")
    if let (Some(month), Ok(day), Ok(year)) = (
        month_for(tokens[0]),
        tokens[1].parse::<u32>(),
        tokens[2].parse::<i32>(),
    ) {
        return chrono::NaiveDate::from_ymd_opt(year, month, day)
            .and_then(|d| d.and_hms_opt(0, 0, 0))
            .map(|d| d.and_utc());
    }
    None
}

/// Parses existing bid/offer/comment counts from Arabic or English labels such as:
/// `93 عروض`, `3 عروض`, `70 تعليقًا`, `عرض واحد`, `عرضان`, `أضف أول عرض`, `لا توجد عروض`.
pub fn parse_offers_count(raw: &str) -> Option<u32> {
    let norm = normalize_text(raw);
    if norm.is_empty() {
        return None;
    }

    if norm.contains("اضف اول عرض")
        || norm.contains("لا توجد عروض")
        || norm.contains("لا يوجد عروض")
        || norm.contains("لا عروض")
        || norm.contains("بدون عروض")
        || norm.contains("no offers")
        || norm.contains("no bids")
    {
        return Some(0);
    }

    if let Some(caps) = OFFERS_NUM_RE.captures(&norm)
        && let Ok(n) = caps[1].parse::<u32>()
    {
        return Some(n);
    }

    if norm.contains("عرض واحد") || norm.contains("تعليق واحد") || norm.contains("متقدم واحد")
    {
        return Some(1);
    }
    if norm.contains("عرضان") || norm.contains("عرضين") || norm.contains("تعليقان")
    {
        return Some(2);
    }

    None
}

/// Parses Arabic or English relative timestamp labels relative to `reference` (scrape time),
/// returning a UTC timestamp when the entire string matches a known relative pattern.
///
/// Examples:
/// - Arabic: `"منذ 24 ثانية"`, `"منذ نصف ساعة"`, `"منذ ساعتين"`, `"منذ يومين و3 ساعات"`, `"الآن"`, `"أمس"`
/// - English: `"just now"`, `"18 min ago"`, `"1 hr ago"`, `"2 days ago"`, `"24s ago"`
///
/// Durations without a relative marker (e.g. `"10 أيام"`, `"5 days"`) intentionally return `None`
/// so project durations are never misinterpreted as publication times.
pub fn parse_relative_datetime(raw: &str, reference: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let norm = normalize_text(raw);
    if norm.is_empty() {
        return None;
    }

    let offset_secs = parse_relative_offset_secs(&norm)?;
    if !(0..=MAX_RELATIVE_SECS).contains(&offset_secs) {
        return None;
    }
    reference.checked_sub_signed(Duration::seconds(offset_secs))
}

fn parse_relative_offset_secs(norm: &str) -> Option<i64> {
    if matches!(
        norm,
        "الان"
            | "منذ قليل"
            | "قبل قليل"
            | "منذ لحظه"
            | "منذ لحظات"
            | "لحظه"
            | "قبل لحظات"
            | "منذ اقل من دقيقه"
            | "اقل من دقيقه"
            | "اقل من ثانيه"
            | "منذ اقل من ثانيه"
            | "توا"
            | "now"
            | "just now"
            | "moments ago"
            | "a moment ago"
            | "a few seconds ago"
            | "less than a minute ago"
            | "< 1 min ago"
            | "<1 min ago"
            | "< 1m ago"
            | "<1m ago"
    ) {
        return Some(0);
    }

    if matches!(norm, "امس" | "البارحه" | "منذ امس" | "yesterday") {
        return Some(86_400);
    }

    if let Some(rest) = norm
        .strip_prefix("منذ ")
        .or_else(|| norm.strip_prefix("قبل "))
    {
        return parse_arabic_duration_secs(rest.trim());
    }

    if let Some(rest) = norm.strip_suffix(" ago") {
        let trimmed = rest.trim();
        let trimmed = trimmed
            .strip_prefix("about ")
            .or_else(|| trimmed.strip_prefix("around "))
            .or_else(|| trimmed.strip_prefix("approx "))
            .or_else(|| trimmed.strip_prefix("approx. "))
            .or_else(|| trimmed.strip_prefix("approximately "))
            .or_else(|| trimmed.strip_prefix('~'))
            .unwrap_or(trimmed)
            .trim();
        return parse_english_duration_secs(trimmed);
    }

    None
}

fn parse_arabic_duration_secs(input: &str) -> Option<i64> {
    if input.is_empty() {
        return None;
    }

    let mut rem = input;
    let mut total: i64 = 0;
    let mut prev_unit_secs: Option<i64> = None;
    let mut matched_any = false;

    loop {
        rem = rem.trim_start();
        if rem.is_empty() {
            break;
        }
        if matched_any {
            if let Some(after_wa) = rem.strip_prefix("و ") {
                rem = after_wa.trim_start();
            } else {
                let after_wa = rem.strip_prefix('و')?;
                rem = after_wa.trim_start();
            }
            if rem.is_empty() {
                return None;
            }
        }

        if let Some(caps) = AR_REL_NUM_PART_RE.captures(rem) {
            let count: i64 = caps[1].parse().ok()?;
            let unit_secs = match &caps[2] {
                "ثانيه" | "ثوان" | "ثواني" | "ث" => 1,
                "دقيقه" | "دقائق" | "د" => 60,
                "ساعه" | "ساعات" | "س" => 3_600,
                "يوم" | "ايام" => 86_400,
                "اسبوع" | "اسابيع" => 7 * 86_400,
                "شهر" | "اشهر" | "شهور" => 30 * 86_400,
                "سنه" | "سنوات" | "سنين" | "عام" | "اعوام" => 365 * 86_400,
                _ => return None,
            };
            let part = count.checked_mul(unit_secs)?;
            total = total.checked_add(part)?;
            prev_unit_secs = Some(unit_secs);
            rem = &rem[caps[0].len()..];
            matched_any = true;
            continue;
        }

        if let Some(caps) = AR_REL_WORD_PART_RE.captures(rem) {
            let token = &caps[1];
            let (part, unit_secs) = match token {
                "ثانيه" | "ثانيه واحده" => (1, 1),
                "ثانيتين" | "ثانيتان" => (2, 1),
                "دقيقه" | "دقيقه واحده" => (60, 60),
                "دقيقتين" | "دقيقتان" => (120, 60),
                "ربع ساعه" => (15 * 60, 60),
                "ثلث ساعه" => (20 * 60, 60),
                "نصف ساعه" | "نص ساعه" => (30 * 60, 60),
                "ساعه الا ربع" => (45 * 60, 60),
                "ساعه" | "ساعه واحده" => (3_600, 3_600),
                "ساعتين" | "ساعتان" => (2 * 3_600, 3_600),
                "يوم" | "يوم واحد" => (86_400, 86_400),
                "يومين" | "يومان" => (2 * 86_400, 86_400),
                "اسبوع" | "اسبوع واحد" => (7 * 86_400, 7 * 86_400),
                "اسبوعين" | "اسبوعان" => (14 * 86_400, 7 * 86_400),
                "شهر" | "شهر واحد" => (30 * 86_400, 30 * 86_400),
                "شهرين" | "شهران" => (60 * 86_400, 30 * 86_400),
                "سنه" | "سنه واحده" | "عام" | "عام واحد" => {
                    (365 * 86_400, 365 * 86_400)
                }
                "سنتين" | "سنتان" | "عامين" | "عامان" => {
                    (2 * 365 * 86_400, 365 * 86_400)
                }
                "نصف" | "نص" => {
                    let base = prev_unit_secs?;
                    (base / 2, base)
                }
                "ربع" => {
                    let base = prev_unit_secs?;
                    (base / 4, base)
                }
                "ثلث" => {
                    let base = prev_unit_secs?;
                    (base / 3, base)
                }
                _ => return None,
            };
            total = total.checked_add(part)?;
            prev_unit_secs = Some(unit_secs);
            rem = &rem[caps[0].len()..];
            matched_any = true;
            continue;
        }

        return None;
    }

    matched_any.then_some(total)
}

fn parse_english_duration_secs(input: &str) -> Option<i64> {
    if input.is_empty() {
        return None;
    }

    let mut rem = input;
    let mut total: i64 = 0;
    let mut matched_any = false;

    while !rem.is_empty() {
        rem = rem.trim_start();
        if rem.is_empty() {
            break;
        }
        let caps = EN_REL_PART_RE.captures(rem)?;
        let count: i64 = match &caps[1] {
            "a" | "an" => 1,
            digits => digits.parse().ok()?,
        };
        let unit_secs = match &caps[2] {
            "s" | "sec" | "secs" | "second" | "seconds" => 1,
            "m" | "min" | "mins" | "minute" | "minutes" => 60,
            "h" | "hr" | "hrs" | "hour" | "hours" => 3_600,
            "d" | "day" | "days" => 86_400,
            "w" | "wk" | "wks" | "week" | "weeks" => 7 * 86_400,
            "mo" | "mos" | "month" | "months" => 30 * 86_400,
            "y" | "yr" | "yrs" | "year" | "years" => 365 * 86_400,
            _ => return None,
        };
        let part = count.checked_mul(unit_secs)?;
        total = total.checked_add(part)?;
        rem = &rem[caps[0].len()..];
        matched_any = true;
    }

    matched_any.then_some(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn utc_date(year: i32, month: u32, day: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(year, month, day, 0, 0, 0).unwrap()
    }

    #[test]
    fn parse_client_joined_date_handles_two_word_levantine_months_in_both_orders() {
        let cases = [
            // Day-first order (with and without hamza / tashkeel / NBSP / commas)
            ("15 كانون الثاني 2024", utc_date(2024, 1, 15)),
            ("1 تشرين الأول 2023", utc_date(2023, 10, 1)),
            ("1 تشرين الاول 2023", utc_date(2023, 10, 1)),
            ("20 تشرين الثاني 2025", utc_date(2025, 11, 20)),
            ("31 كانون الأول 2022", utc_date(2022, 12, 31)),
            ("31 كانون الاول 2022", utc_date(2022, 12, 31)),
            ("5 كانون\u{00a0}الثاني 2024", utc_date(2024, 1, 5)),
            ("7 تشرين الأوّل 2024", utc_date(2024, 10, 7)),
            // Month-first order (with Arabic/ASCII commas)
            ("كانون الثاني 15، 2024", utc_date(2024, 1, 15)),
            ("تشرين الأول 1, 2023", utc_date(2023, 10, 1)),
            ("تشرين الثاني 20 2025", utc_date(2025, 11, 20)),
            ("كانون الأول 31، 2022", utc_date(2022, 12, 31)),
        ];

        for (raw, expected) in cases {
            assert_eq!(
                parse_client_joined_date(raw),
                Some(expected),
                "failed to parse joined date: {raw:?}"
            );
        }
    }

    #[test]
    fn parse_client_joined_date_preserves_existing_formats_and_rejects_invalid_dates() {
        assert_eq!(
            parse_client_joined_date("1 يناير 2025"),
            Some(utc_date(2025, 1, 1))
        );
        assert_eq!(
            parse_client_joined_date("January 1, 2025"),
            Some(utc_date(2025, 1, 1))
        );
        assert_eq!(
            parse_client_joined_date("2025-01-01"),
            Some(utc_date(2025, 1, 1))
        );
        assert_eq!(
            parse_client_joined_date("15 شباط 2024"),
            Some(utc_date(2024, 2, 15))
        );
        assert_eq!(parse_client_joined_date("32 كانون الثاني 2024"), None);
        assert_eq!(parse_client_joined_date("15 كانون 2024"), None);
        assert_eq!(parse_client_joined_date(""), None);
    }

    #[test]
    fn parse_relative_datetime_prefers_full_arabic_units_over_single_letter_aliases() {
        let now = utc_date(2026, 12, 29);
        assert_eq!(
            parse_relative_datetime("منذ 5 سنوات", now),
            Some(now - Duration::days(5 * 365))
        );
        assert_eq!(
            parse_relative_datetime("منذ 6 سنوات", now),
            Some(now - Duration::days(6 * 365))
        );
        assert_eq!(
            parse_relative_datetime("منذ 3 ساعات", now),
            Some(now - Duration::hours(3))
        );
        assert_eq!(
            parse_relative_datetime("منذ 23 دقيقة", now),
            Some(now - Duration::minutes(23))
        );
        assert_eq!(
            parse_relative_datetime("البارحة", now),
            Some(now - Duration::days(1))
        );
    }
}

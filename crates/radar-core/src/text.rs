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
    let mut prev_space = true;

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
                for lc in normalized.to_lowercase() {
                    out.push(lc);
                }
            }
        }
    }

    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Cleans extracted HTML text for display/storage while preserving Arabic/English wording
/// and collapsing excessive whitespace.
pub fn clean_display_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_space = true;
    for ch in input.chars() {
        match ch {
            '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' => continue,
            '\u{00A0}' => {
                if !prev_space {
                    out.push(' ');
                    prev_space = true;
                }
            }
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
    out.trim().to_string()
}

/// Parses structured budget bounds from marketplace strings such as:
/// `$25 - $50`, `$50.00`, `10 - 25 $`, `$100`, `500 دولار`, `٢٥٠ - ٥٠٠ دولار`.
pub fn parse_budget(raw: &str) -> (Option<f64>, Option<f64>, Option<String>) {
    let folded = fold_digits(raw).replace(',', "");
    let lower = folded.to_lowercase();
    let has_usd = lower.contains('$') || lower.contains("usd") || lower.contains("دولار");
    if !has_usd {
        return (None, None, None);
    }

    let cleaned = lower
        .replace('$', " ")
        .replace("usd", " ")
        .replace("دولارات", " ")
        .replace("دولار", " ");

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
        return (Some(min_val), Some(max_val), Some("USD".to_string()));
    }

    if let Some(caps) = BUDGET_SINGLE_RE.captures(&cleaned)
        && let Ok(val) = caps[1].parse::<f64>()
        && val.is_finite()
        && val > 0.0
        && val < 1e9
    {
        return (Some(val), Some(val), Some("USD".to_string()));
    }

    (None, None, None)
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

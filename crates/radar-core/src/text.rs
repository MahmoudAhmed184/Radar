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
        r"^(\d+)\s*(ثانيه|ثوان|ثواني|ث|دقيقه|دقائق|د|ساعه|ساعات|س|يوم|ايام|اسبوع|اسابيع|شهر|اشهر|شهور|سنه|سنوات|سنين|عام|اعوام)(?:\s+واحد[ه]?|\s+)?",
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

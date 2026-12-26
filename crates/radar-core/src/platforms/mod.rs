pub mod kafiil;
pub mod khamsat;
pub mod mostaql;
pub mod nafezly;

use crate::model::{JobDetailData, ListingStub, Platform};
use crate::seams::HttpResponse;
use crate::text::ParsedBudget;
use scraper::{ElementRef, Selector};
use std::collections::HashSet;
use url::Url;

/// Common synchronous parser interface implemented independently per marketplace.
/// All `scraper::Html` parsing completes synchronously inside these methods so no
/// non-`Send` DOM types ever cross an `.await` boundary.
pub trait PlatformParser: Send + Sync {
    fn platform(&self) -> Platform;
    fn listing_url(&self) -> &'static str;
    fn parse_listing(&self, html: &str) -> Vec<ListingStub>;
    fn parse_detail(&self, html: &str) -> JobDetailData;
}

/// Returns the isolated zero-allocation static parser instance for a given platform.
pub fn parser_for(platform: Platform) -> &'static dyn PlatformParser {
    match platform {
        Platform::Mostaql => &mostaql::MostaqlParser,
        Platform::Khamsat => &khamsat::KhamsatParser,
        Platform::Nafezly => &nafezly::NafezlyParser,
        Platform::Kafiil => &kafiil::KafiilParser,
    }
}

/// Zero-allocation ASCII case-insensitive substring check.
/// `needle_lower` must have lowercase ASCII letters (non-ASCII UTF-8 bytes match verbatim).
#[inline]
pub(crate) fn contains_ascii_icase(haystack: &str, needle_lower: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle_lower.as_bytes();
    if n.is_empty() {
        return true;
    }
    if n.len() > h.len() {
        return false;
    }
    let first_lo = n[0];
    let first_hi = first_lo.to_ascii_uppercase();
    let limit = h.len() - n.len();
    if first_lo == first_hi {
        let mut i = 0;
        while i <= limit {
            if h[i] == first_lo && h[i..i + n.len()].eq_ignore_ascii_case(n) {
                return true;
            }
            i += 1;
        }
    } else {
        let mut i = 0;
        while i <= limit {
            let b = h[i];
            if (b == first_lo || b == first_hi) && h[i..i + n.len()].eq_ignore_ascii_case(n) {
                return true;
            }
            i += 1;
        }
    }
    false
}

const MARKETPLACE_MARKERS: &[&str] = &[
    "project-row",
    "forum_post",
    "id=\"topics\"",
    "id='topics'",
    "id=\"requests\"",
    "id='requests'",
    "topic-main",
    "project-box",
    "main-nafez-box-styles",
    "project-post__body",
    "replace_urls",
    "id=\"projects\"",
    "id='projects'",
    "class=\"info-table\"",
    "class='info-table'",
    "id=\"projectdetailstab\"",
    "id='projectdetailstab'",
    "id=\"project-meta-panel\"",
    "id='project-meta-panel'",
];

const ANTI_BOT_MARKERS: &[&str] = &[
    "just a moment...",
    "attention required! | cloudflare",
    "cf-browser-verification",
    "cf_chl_",
    "__cf_chl_",
    "challenge-platform",
    "challenges.cloudflare.com/turnstile",
    "cf-turnstile",
    "ddos-guard",
    "window.gokuprops",
    "awswafcookiedomainlist",
    "awswafintegration",
];

/// Detects HTTP 403/429/202 rate limits and WAF/Cloudflare anti-bot challenge responses
/// (including AWS WAF HTTP 202 `x-amzn-waf-action: challenge` and Cloudflare `cf-mitigated`).
pub fn is_anti_bot_block(resp: &HttpResponse) -> bool {
    if resp.status == 403 || resp.status == 429 || resp.status == 202 {
        return true;
    }
    if resp.header("x-amzn-waf-action").is_some()
        || resp.header("cf-mitigated").is_some()
        || resp.header("cf-chl-bypass").is_some()
    {
        return true;
    }

    let body = resp.body.as_str();
    if resp.status == 200
        && MARKETPLACE_MARKERS
            .iter()
            .any(|m| contains_ascii_icase(body, m))
    {
        return false;
    }

    ANTI_BOT_MARKERS
        .iter()
        .any(|m| contains_ascii_icase(body, m))
}

/// Resolves a candidate href against a pre-parsed `base_url` and enforces `https` and exact/subdomain host matching.
pub(crate) fn resolve_platform_url_parsed(
    base_url: &Url,
    expected_host: &str,
    href: Option<&str>,
) -> Option<Url> {
    let raw = href?.trim();
    if raw.is_empty() {
        return None;
    }
    let url = base_url.join(raw).ok()?;
    if url.scheme() != "https" {
        return None;
    }
    let host = url.host_str()?;
    let matches_host = host.eq_ignore_ascii_case(expected_host)
        || (host.len() > expected_host.len() + 1
            && host.as_bytes()[host.len() - expected_host.len() - 1] == b'.'
            && host[host.len() - expected_host.len()..].eq_ignore_ascii_case(expected_host));
    if !matches_host {
        return None;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    Some(url)
}

pub(crate) fn resolve_platform_url(
    base_url: &Url,
    expected_host: &str,
    href: Option<&str>,
) -> Option<String> {
    resolve_platform_url_parsed(base_url, expected_host, href).map(Url::into)
}

pub(crate) fn selector(css: &str) -> Selector {
    Selector::parse(css).expect("valid static CSS selector")
}

/// Extracts and cleans element text in a single pass with one String allocation
/// (inserting a space boundary between adjacent text nodes, collapsing whitespace, and stripping bidi marks).
pub(crate) fn element_text(el: ElementRef<'_>) -> String {
    let mut out = String::new();
    let mut prev_space = true;
    for segment in el.text() {
        if !prev_space {
            out.push(' ');
            prev_space = true;
        }
        for ch in segment.chars() {
            match ch {
                '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' => {
                    continue;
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
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

pub(crate) fn push_unique_skill(skills: &mut Vec<String>, seen: &mut HashSet<String>, raw: String) {
    if !raw.is_empty() && seen.insert(raw.to_lowercase()) {
        skills.push(raw);
    }
}

pub(crate) fn apply_parsed_budget(
    budget: ParsedBudget,
    budget_min: &mut Option<f64>,
    budget_max: &mut Option<f64>,
    currency: &mut Option<String>,
    budget_raw: &mut Option<String>,
) {
    if budget.min.is_some() || budget.max.is_some() {
        *budget_min = budget.min;
        *budget_max = budget.max;
        *currency = budget.currency;
        *budget_raw = budget.raw;
    } else if budget.raw.is_some() {
        *currency = budget.currency;
        *budget_raw = budget.raw;
    }
}

pub(crate) fn parse_datetime_opt(raw: Option<&str>) -> Option<chrono::DateTime<chrono::Utc>> {
    let s = raw?.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
        return Some(dt.with_timezone(&chrono::Utc));
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc2822(s) {
        return Some(dt.with_timezone(&chrono::Utc));
    }
    if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S") {
        return Some(naive.and_utc());
    }
    if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(s, "%d/%m/%Y %H:%M:%S GMT") {
        return Some(naive.and_utc());
    }
    if let Ok(date) = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d")
        && let Some(naive) = date.and_hms_opt(0, 0, 0)
    {
        return Some(naive.and_utc());
    }
    None
}

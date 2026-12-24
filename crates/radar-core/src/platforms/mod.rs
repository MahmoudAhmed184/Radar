pub mod kafiil;
pub mod khamsat;
pub mod mostaql;
pub mod nafezly;

use crate::model::{JobDetailData, ListingStub, Platform};
use crate::seams::HttpResponse;
use scraper::{ElementRef, Selector};
use std::sync::Arc;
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

/// Returns the isolated parser instance for a given platform.
pub fn parser_for(platform: Platform) -> Arc<dyn PlatformParser> {
    match platform {
        Platform::Mostaql => Arc::new(mostaql::MostaqlParser),
        Platform::Khamsat => Arc::new(khamsat::KhamsatParser),
        Platform::Nafezly => Arc::new(nafezly::NafezlyParser),
        Platform::Kafiil => Arc::new(kafiil::KafiilParser),
    }
}

/// Detects HTTP 403/429 rate limits and WAF/Cloudflare anti-bot challenge responses
/// (including AWS WAF HTTP 202 `x-amzn-waf-action: challenge` and Cloudflare `cf-mitigated`).
pub fn is_anti_bot_block(resp: &HttpResponse) -> bool {
    if resp.status == 403 || resp.status == 429 {
        return true;
    }
    if resp.status == 202
        && (resp.header("x-amzn-waf-action").is_some() || resp.body.trim().is_empty())
    {
        return true;
    }
    if resp.header("x-amzn-waf-action").is_some()
        || resp.header("cf-mitigated").is_some()
        || resp.header("cf-chl-bypass").is_some()
    {
        return true;
    }

    let lower = resp.body.to_ascii_lowercase();
    let has_marketplace_marker = [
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
    ]
    .iter()
    .any(|m| lower.contains(m));

    if resp.status == 200 && has_marketplace_marker {
        return false;
    }

    [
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
    ]
    .iter()
    .any(|m| lower.contains(m))
}

/// Resolves a candidate href against a pre-parsed `base_url` and enforces `https` and exact/subdomain host matching.
pub(crate) fn resolve_platform_url(
    base_url: &Url,
    expected_host: &str,
    href: Option<&str>,
) -> Option<String> {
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
    Some(url.to_string())
}

pub(crate) fn selector(css: &str) -> Selector {
    Selector::parse(css).expect("valid static CSS selector")
}

pub(crate) fn element_text(el: ElementRef<'_>) -> String {
    let joined = el.text().collect::<Vec<_>>().join(" ");
    crate::text::clean_display_text(&joined)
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

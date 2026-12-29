pub mod kafiil;
pub mod khamsat;
pub mod mostaql;
pub mod nafezly;
pub mod rss;

use crate::model::{ClientMetrics, JobDetailData, ListingStub, Platform, host_matches_domain};
use crate::scoring::{ClientProfileParser, lazy_client_profile_url};
use crate::seams::HttpResponse;
use crate::text::{
    ParsedBudget, normalize_text, parse_client_joined_date, parse_relative_datetime,
};
use chrono::{DateTime, Utc};
use regex::Regex;
use scraper::{ElementRef, Html, Selector};
use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::OnceLock;
use url::Url;

/// Common synchronous parser interface implemented independently per marketplace.
/// All `scraper::Html` parsing completes synchronously inside these methods so no
/// non-`Send` DOM types ever cross an `.await` boundary.
pub trait PlatformParser: Send + Sync {
    fn platform(&self) -> Platform;
    fn listing_url(&self) -> &'static str;
    /// Returns the public RSS 2.0 feed URL when supported by this platform (#82).
    fn rss_url(&self) -> Option<&'static str> {
        self.platform().rss_url()
    }
    /// Parses a public RSS 2.0 XML listing feed into deduplicated `ListingStub` records (#82).
    fn parse_rss(&self, _xml: &str) -> Result<Vec<ListingStub>, String> {
        Err(format!(
            "{} does not support RSS listing discovery",
            self.platform().display_name()
        ))
    }
    /// Returns the paginated listing URL for `page` (`1`-indexed) when the platform supports
    /// bounded paginated catch-up (#80). Returns `None` otherwise.
    fn paginated_listing_url(&self, _page: u32) -> Option<String> {
        None
    }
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

/// Returns the isolated zero-allocation static client-profile parser for `platform`.
pub fn client_profile_parser_for(platform: Platform) -> Option<&'static dyn ClientProfileParser> {
    match platform {
        Platform::Mostaql => Some(&mostaql::MostaqlClientProfileParser),
        Platform::Khamsat => Some(&khamsat::KhamsatClientProfileParser),
        Platform::Nafezly => Some(&nafezly::NafezlyClientProfileParser),
        Platform::Kafiil => Some(&kafiil::KafiilClientProfileParser),
    }
}

pub(crate) fn init_profile_metrics(platform: Platform, client_id: &str) -> Option<ClientMetrics> {
    let url = lazy_client_profile_url(platform, client_id)?;
    Some(ClientMetrics {
        client_id: Some(client_id.trim().to_string()),
        client_profile_url: Some(url),
        ..ClientMetrics::default()
    })
}

pub(crate) fn has_extracted_profile_signals(metrics: &ClientMetrics) -> bool {
    metrics.client_name.is_some()
        || metrics.client_type.is_some()
        || metrics.client_joined.is_some()
        || metrics.client_joined_at.is_some()
        || metrics.client_country.is_some()
        || !metrics.hiring_rate.is_missing()
        || !metrics.open_projects.is_missing()
        || !metrics.in_progress_projects.is_missing()
        || !metrics.ongoing_communications.is_missing()
        || !metrics.completed_projects.is_missing()
        || metrics.email_verified.is_some()
        || metrics.phone_verified.is_some()
        || metrics.identity_verified.is_some()
        || metrics.payment_verified.is_some()
        || metrics.buyer_level.is_some()
        || !metrics.rating.is_missing()
        || !metrics.rating_count.is_missing()
        || metrics.last_seen_at.is_some()
}

pub(crate) fn parse_joined_with_relative(raw: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    parse_client_joined_date(raw)
        .or_else(|| parse_datetime_opt(Some(raw)))
        .or_else(|| parse_relative_datetime(raw, now))
}

pub(crate) fn parse_last_seen(raw: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let norm = normalize_text(raw);
    if norm.is_empty() {
        return None;
    }
    if matches!(
        norm.as_str(),
        "متصل الان" | "متواجد الان" | "متصل" | "online" | "online now"
    ) {
        return Some(now);
    }
    parse_datetime_opt(Some(raw)).or_else(|| parse_relative_datetime(raw, now))
}

/// Compiles a static list of literal markers into a single case-insensitive SIMD multi-pattern regex.
pub(crate) fn compile_icase_literals(literals: &[&str]) -> Regex {
    let mut pattern = String::from("(?i:");
    for (i, lit) in literals.iter().enumerate() {
        if i > 0 {
            pattern.push('|');
        }
        pattern.push_str(&regex::escape(lit));
    }
    pattern.push(')');
    Regex::new(&pattern).expect("static literal regex")
}

fn marketplace_marker_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        compile_icase_literals(&[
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
        ])
    })
}

fn anti_bot_marker_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        compile_icase_literals(&[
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
        ])
    })
}

fn passive_kafiil_jsd_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)/cdn-cgi/challenge-platform/scripts/jsd/main\.js(?:\?[a-z0-9=&_-]*)?")
            .expect("static passive jsd regex")
    })
}

fn private_403_disqualifier_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        compile_icase_literals(&[
            "error 1020",
            "error 1015",
            "error 1006",
            "error 1007",
            "error 1008",
            "error 1010",
            "cloudflare ray id",
            "cf-ray",
            "cf-error-details",
            "cf-error-overview",
            "cf-wrapper",
            "sorry, you have been blocked",
            "enable javascript and cookies to continue",
            "checking your browser",
            "captcha",
            "recaptcha",
            "hcaptcha",
            "arkoselabs",
            "geetest",
            "rate limit",
            "rate-limit",
            "too many requests",
            "you are being rate limited",
            "access denied",
            "x-amzn-waf",
            "aws-waf",
            "please log in",
            "please sign in",
            "must be logged in",
            "sign in to continue",
            "تسجيل الدخول",
            "يجب تسجيل الدخول",
            "قم بتسجيل الدخول",
            "سجل الدخول للمتابعة",
        ])
    })
}

fn has_challenge_or_rate_limit_headers(resp: &HttpResponse) -> bool {
    if resp.header("x-amzn-waf-action").is_some()
        || resp.header("cf-mitigated").is_some()
        || resp.header("cf-chl-bypass").is_some()
        || resp.header("retry-after").is_some()
        || resp.header("www-authenticate").is_some()
    {
        return true;
    }
    resp.header("x-ratelimit-remaining")
        .is_some_and(|v| v.trim() == "0")
}

fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host == "127.0.0.1"
        || host == "[::1]"
        || host == "::1"
}

fn has_auth_path_segment(path: &str) -> bool {
    path.split('/').any(|seg| {
        matches!(
            seg.to_ascii_lowercase().as_str(),
            "login" | "signin" | "sign-in" | "auth"
        )
    })
}

fn is_disallowed_403_url(url: &str, expected_platform: Platform) -> bool {
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    if let Some(host) = parsed.host_str() {
        if host_matches_domain(host, "accounts.hsoub.com") {
            return true;
        }
        if !is_loopback_host(host) && !host_matches_domain(host, expected_platform.host()) {
            return true;
        }
    }
    let path = parsed.path().trim_end_matches('/');
    if has_auth_path_segment(path) {
        return true;
    }
    path.is_empty()
        || matches!(
            path,
            "/projects" | "/requests" | "/community/requests" | "/home"
        )
}

fn has_login_form_markup(doc: &Html) -> bool {
    static PW_SEL: OnceLock<Selector> = OnceLock::new();
    static FORM_SEL: OnceLock<Selector> = OnceLock::new();
    let pw_sel = PW_SEL.get_or_init(|| selector("input[type='password']"));
    if doc.select(pw_sel).next().is_some() {
        return true;
    }
    let form_sel = FORM_SEL.get_or_init(|| selector("form[action]"));
    doc.select(form_sel).any(|form| {
        let Some(action) = form.value().attr("action") else {
            return false;
        };
        let path = Url::parse(action)
            .map(|u| u.path().to_string())
            .unwrap_or_else(|_| {
                action
                    .split(['?', '#'])
                    .next()
                    .unwrap_or(action)
                    .to_string()
            });
        has_auth_path_segment(&path)
    })
}

fn matches_nafezly_private_403_markup(doc: &Html) -> bool {
    static TITLE_SEL: OnceLock<Selector> = OnceLock::new();
    static META_SEL: OnceLock<Selector> = OnceLock::new();
    static HEADING_SEL: OnceLock<Selector> = OnceLock::new();
    static ICON_SEL: OnceLock<Selector> = OnceLock::new();

    let title_ok = doc
        .select(TITLE_SEL.get_or_init(|| selector("title")))
        .any(|el| element_text(el).contains("خطأ 403 | نفذلي"))
        || doc
            .select(META_SEL.get_or_init(|| selector("meta[name='nafezly-title']")))
            .any(|el| {
                el.value()
                    .attr("content")
                    .is_some_and(|c| c.contains("خطأ 403 | نفذلي"))
            });
    if !title_ok {
        return false;
    }

    let heading_sel = HEADING_SEL.get_or_init(|| selector(".main-nafez-box-styles h3"));
    let icon_sel = ICON_SEL.get_or_init(|| selector(".fa-exclamation-triangle"));
    doc.select(heading_sel).any(|h3| {
        h3.select(icon_sel).next().is_some()
            && element_text(h3).contains("403 | غير مصرح لك بتنفيذ هذه العملية")
    })
}

fn matches_kafiil_private_403_markup(doc: &Html) -> bool {
    static SITE_SEL: OnceLock<Selector> = OnceLock::new();
    static HELP_SEL: OnceLock<Selector> = OnceLock::new();
    static IMG_SEL: OnceLock<Selector> = OnceLock::new();
    static DESC_SEL: OnceLock<Selector> = OnceLock::new();

    let site_ok = doc
        .select(SITE_SEL.get_or_init(|| selector("meta[property='og:site_name']")))
        .any(|el| {
            el.value()
                .attr("content")
                .is_some_and(|c| c.trim().eq_ignore_ascii_case("kaf"))
        });
    if !site_ok {
        return false;
    }

    let help_sel = HELP_SEL.get_or_init(|| selector(".help-center"));
    let img_sel = IMG_SEL.get_or_init(|| selector("img[src]"));
    let desc_sel = DESC_SEL.get_or_init(|| selector("p.about-desc"));
    doc.select(help_sel).any(|container| {
        let has_forbidden_bg = container
            .value()
            .attr("style")
            .is_some_and(|s| s.to_ascii_lowercase().contains("forbidden.png"));
        let has_no_entry_img = container.select(img_sel).any(|img| {
            img.value()
                .attr("src")
                .is_some_and(|src| src.to_ascii_lowercase().contains("no-entry.png"))
        });
        let has_403_text = container.select(desc_sel).any(|p| {
            element_text(p).contains("403 | غير مصرح لك بإتخاذ هذا الإجراء أو الدخول إلى هذه الصفحة")
        });
        has_forbidden_bg && has_no_entry_img && has_403_text
    })
}

/// Returns `true` only when `resp` is a verified origin-served private or removed HTTP `403`
/// project error page on Nafezly or Kafiil with no challenge, WAF, CAPTCHA, rate-limit, or
/// login-gate signals. Fails safe to `false` on any ambiguity or unrecognized markup (#79).
pub fn is_private_or_removed_403(resp: &HttpResponse, platform: Option<Platform>) -> bool {
    if resp.status != 403 {
        return false;
    }
    let Some(effective_platform) = platform.or_else(|| Platform::from_url(&resp.url)) else {
        return false;
    };
    if !matches!(effective_platform, Platform::Nafezly | Platform::Kafiil) {
        return false;
    }
    if has_challenge_or_rate_limit_headers(resp) {
        return false;
    }
    if is_disallowed_403_url(&resp.url, effective_platform) {
        return false;
    }

    let body = resp.body.as_str();
    if body.trim().is_empty() {
        return false;
    }

    // Live Kafiil origin pages (including its 403 error page) include Cloudflare's passive
    // JS detection beacon `/cdn-cgi/challenge-platform/scripts/jsd/main.js`. Strip only that
    // exact beacon path so real challenge-platform interstitials still fail safe to block.
    let anti_bot_checked: Cow<'_, str> = if effective_platform == Platform::Kafiil {
        match passive_kafiil_jsd_re().replace_all(body, "") {
            Cow::Borrowed(_) => Cow::Borrowed(body),
            Cow::Owned(cleaned) => Cow::Owned(cleaned),
        }
    } else {
        Cow::Borrowed(body)
    };
    if anti_bot_marker_re().is_match(&anti_bot_checked)
        || private_403_disqualifier_re().is_match(body)
    {
        return false;
    }

    let doc = Html::parse_document(body);
    if has_login_form_markup(&doc) {
        return false;
    }

    match effective_platform {
        Platform::Nafezly => matches_nafezly_private_403_markup(&doc),
        Platform::Kafiil => matches_kafiil_private_403_markup(&doc),
        Platform::Mostaql | Platform::Khamsat => false,
    }
}

/// Detects HTTP 403/429/202 rate limits and WAF/Cloudflare anti-bot challenge responses
/// (including AWS WAF HTTP 202 `x-amzn-waf-action: challenge` and Cloudflare `cf-mitigated`).
///
/// Verified origin-served private/removed HTTP `403` error pages on Nafezly and Kafiil return
/// `false` so tracked polling does not trigger `moli` or platform backoff; every ambiguous or
/// challenge-bearing `403` fails safe to `true` (#79).
pub fn is_anti_bot_block(resp: &HttpResponse, platform: Option<Platform>) -> bool {
    if resp.status == 403 {
        return !is_private_or_removed_403(resp, platform);
    }
    if resp.status == 429 || resp.status == 202 {
        return true;
    }
    if resp.header("x-amzn-waf-action").is_some()
        || resp.header("cf-mitigated").is_some()
        || resp.header("cf-chl-bypass").is_some()
    {
        return true;
    }

    let body = resp.body.as_str();
    if resp.status == 200 && marketplace_marker_re().is_match(body) {
        return false;
    }

    anti_bot_marker_re().is_match(body)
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
    if !host_matches_domain(host, expected_host) {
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

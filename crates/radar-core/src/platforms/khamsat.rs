use crate::model::{ClientMetrics, JobDetailData, ListingStub, Platform};
use crate::platforms::{
    PlatformParser, element_text, parse_datetime_opt, resolve_platform_url, selector,
};
use crate::text::{normalize_text, parse_offers_count, parse_project_status};
use regex::Regex;
use scraper::{Html, Selector};
use std::collections::HashSet;
use std::sync::LazyLock;
use url::Url;

static BASE_URL: LazyLock<Url> =
    LazyLock::new(|| Url::parse("https://khamsat.com").expect("valid khamsat base url"));
static REQUEST_ID_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"/(?:community/)?requests/(\d+)").expect("valid khamsat id regex")
});
static TOPIC_MAIN_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("section.topic-main .post-text, .topic-main .post-text"));
static BODY_FALLBACK_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector(
        ".card-body > article.replace_urls, article.replace_urls, [itemprop='articleBody'], .topic-body, .post-body, .content-body, .comment-body, main article",
    )
});
static DETAIL_CATEGORY_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("p.topic-facts a[href*='/requests?category=']"));
static PROPOSALS_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector("p.topic-facts a[href*='#proposals'] b.num, p.topic-facts a[href*='#proposals']")
});
static SIDEBAR_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("#community_sidebar #sidebar, #sidebar"));
static SPAN_TITLE_SEL: LazyLock<Selector> = LazyLock::new(|| selector("span[title]"));
static DETAIL_TIME_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector("p.topic-facts time[datetime], time[datetime], time, .meta time, .comment-time")
});
static CLIENT_LINK_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("p.topic-facts a.user-link, a.username"));
static STATUS_BADGE_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector("p.topic-facts span.row-label, span.badge, span.label, .topic-status")
});
static MODERN_ROW_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("ol#requests li[id^='request-'], ol#topics li[id^='topic-']"));
static MODERN_TITLE_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector("h3.topic-title a[href*='/requests/'], h3.row-name a[href*='/requests/']")
});
static MODERN_TIME_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector("span.when-wide time[datetime], p.meta time[datetime], time[datetime]")
});
static MODERN_CATEGORY_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("p.meta a[href*='/requests?category=']"));
static MODERN_REPLIES_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector(
        "a[href*='#proposals'] b.num, a[href*='#proposals'], a[href*='#replies'] b.num, a[href*='#replies']",
    )
});
static LEGACY_ROW_SEL: LazyLock<Selector> = LazyLock::new(|| selector("tr.forum_post"));
static LEGACY_TITLE_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".details-head a[href*='/requests/']"));
static LEGACY_TIME_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector(".details-td li.d-lg-inline-block span[title], .details-td span[title]")
});

pub struct KhamsatParser;

impl PlatformParser for KhamsatParser {
    fn platform(&self) -> Platform {
        Platform::Khamsat
    }

    fn listing_url(&self) -> &'static str {
        Platform::Khamsat.listing_url()
    }

    fn parse_listing(&self, html: &str) -> Vec<ListingStub> {
        let doc = Html::parse_document(html);
        let mut jobs = parse_modern_topics(&doc);
        if jobs.is_empty() {
            jobs = parse_legacy_forum_rows(&doc);
        }
        jobs
    }

    fn parse_detail(&self, html: &str) -> JobDetailData {
        let doc = Html::parse_document(html);
        // Prefer the client's request body inside `topic-main` so longer proposals are excluded.
        let mut detail = JobDetailData {
            description: doc
                .select(&TOPIC_MAIN_SEL)
                .next()
                .map(element_text)
                .filter(|t| !t.is_empty()),
            ..Default::default()
        };

        if detail.description.is_none() {
            // Pick longest non-empty body across legacy Khamsat content selectors.
            detail.description = doc
                .select(&BODY_FALLBACK_SEL)
                .map(element_text)
                .filter(|t| !t.is_empty())
                .max_by_key(|t| t.len());
        }

        detail.category = doc
            .select(&DETAIL_CATEGORY_SEL)
            .next()
            .map(element_text)
            .filter(|t| !t.is_empty());

        detail.offers_count = doc
            .select(&PROPOSALS_SEL)
            .next()
            .and_then(|el| parse_offers_count(&element_text(el)));

        // Khamsat community requests do not carry structured budgets.
        detail.budget_min = None;
        detail.budget_max = None;
        detail.currency = None;

        let mut metrics = ClientMetrics::default();
        if let Some(name) = doc
            .select(&CLIENT_LINK_SEL)
            .map(element_text)
            .find(|t| !t.is_empty())
        {
            metrics.client_name = Some(name);
        }
        for el in doc.select(&STATUS_BADGE_SEL) {
            let raw = element_text(el);
            let norm = normalize_text(&raw);
            if norm.contains("مغلق") || norm.contains("مفتوح") {
                detail.project_status = Some(parse_project_status(&raw));
                metrics.project_status_raw = Some(raw);
                break;
            }
        }
        detail.client_metrics_json = metrics.to_json_if_non_empty();

        // Sidebar publish date preferred; fall back to <time datetime="...">.
        let mut sidebar_date = None;
        for sidebar in doc.select(&SIDEBAR_SEL) {
            for span in sidebar.select(&SPAN_TITLE_SEL) {
                let near_publish_label = span
                    .ancestors()
                    .take(4)
                    .filter_map(scraper::ElementRef::wrap)
                    .any(|anc| normalize_text(&element_text(anc)).contains("تاريخ النشر"));
                if near_publish_label {
                    sidebar_date = span
                        .value()
                        .attr("title")
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned);
                    if sidebar_date.is_some() {
                        break;
                    }
                }
            }
            if sidebar_date.is_some() {
                break;
            }
        }

        if let Some(raw) = sidebar_date {
            detail.posted_at = parse_datetime_opt(Some(&raw));
            detail.posted_raw = Some(raw);
        } else if let Some(el) = doc.select(&DETAIL_TIME_SEL).next() {
            let raw = el
                .value()
                .attr("datetime")
                .or_else(|| el.value().attr("title"))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            detail.posted_at = parse_datetime_opt(raw.as_deref());
            detail.posted_raw = raw.or_else(|| {
                let t = element_text(el);
                (!t.is_empty()).then_some(t)
            });
        }

        detail
    }
}

/// Current `/requests` (`<ol id="requests"><li id="request-ID">`) and Dec 2026 `/community/requests`
/// (`<ol id="topics"><li id="topic-ID">`) layouts.
fn parse_modern_topics(doc: &Html) -> Vec<ListingStub> {
    let mut jobs = Vec::new();
    let mut seen = HashSet::new();

    for row in doc.select(&MODERN_ROW_SEL) {
        let Some(link) = row.select(&MODERN_TITLE_SEL).next() else {
            continue;
        };
        let Some(url) = resolve_platform_url(&BASE_URL, "khamsat.com", link.value().attr("href"))
        else {
            continue;
        };
        let Some(caps) = REQUEST_ID_RE.captures(&url) else {
            continue;
        };
        let external_id = caps[1].to_string();
        let title = element_text(link);
        if title.is_empty() || !seen.insert(external_id.clone()) {
            continue;
        }

        let time_el = row.select(&MODERN_TIME_SEL).next();
        let posted_raw = time_el.and_then(|el| {
            el.value()
                .attr("datetime")
                .map(ToOwned::to_owned)
                .or_else(|| {
                    let t = element_text(el);
                    (!t.is_empty()).then_some(t)
                })
        });
        let posted_at = time_el.and_then(|el| parse_datetime_opt(el.value().attr("datetime")));

        let category = row
            .select(&MODERN_CATEGORY_SEL)
            .next()
            .map(element_text)
            .filter(|t| !t.is_empty())
            .or_else(|| Some("community_requests".to_string()));

        let offers_count = row
            .select(&MODERN_REPLIES_SEL)
            .next()
            .and_then(|el| parse_offers_count(&element_text(el)));

        jobs.push(ListingStub {
            platform: Platform::Khamsat,
            external_id,
            title,
            url,
            excerpt: None,
            budget_min: None,
            budget_max: None,
            currency: None,
            budget_raw: None,
            category,
            skills: Vec::new(),
            offers_count,
            project_type: None,
            renew_every: None,
            renew_raw: None,
            duration_raw: None,
            duration_days: None,
            project_status: None,
            client_metrics_json: None,
            is_pinned: false,
            posted_at,
            posted_raw,
        });
    }

    jobs
}

/// Legacy layout (used prior to Dec 2026): `tr.forum_post`.
fn parse_legacy_forum_rows(doc: &Html) -> Vec<ListingStub> {
    let mut jobs = Vec::new();
    let mut seen = HashSet::new();

    for row in doc.select(&LEGACY_ROW_SEL) {
        let Some(link) = row.select(&LEGACY_TITLE_SEL).next() else {
            continue;
        };
        let Some(url) = resolve_platform_url(&BASE_URL, "khamsat.com", link.value().attr("href"))
        else {
            continue;
        };
        let Some(caps) = REQUEST_ID_RE.captures(&url) else {
            continue;
        };
        let external_id = caps[1].to_string();
        let title = element_text(link);
        if title.is_empty() || !seen.insert(external_id.clone()) {
            continue;
        }

        let time_el = row.select(&LEGACY_TIME_SEL).next();
        let posted_raw = time_el.and_then(|el| {
            el.value().attr("title").map(ToOwned::to_owned).or_else(|| {
                let t = element_text(el);
                (!t.is_empty()).then_some(t)
            })
        });
        let posted_at = time_el.and_then(|el| parse_datetime_opt(el.value().attr("title")));

        jobs.push(ListingStub {
            platform: Platform::Khamsat,
            external_id,
            title,
            url,
            excerpt: None,
            budget_min: None,
            budget_max: None,
            currency: None,
            budget_raw: None,
            category: Some("community_requests".to_string()),
            skills: Vec::new(),
            offers_count: None,
            project_type: None,
            renew_every: None,
            renew_raw: None,
            duration_raw: None,
            duration_days: None,
            project_status: None,
            client_metrics_json: None,
            is_pinned: false,
            posted_at,
            posted_raw,
        });
    }

    jobs
}

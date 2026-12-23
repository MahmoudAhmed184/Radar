use crate::model::{JobDetailData, ListingStub, Platform};
use crate::platforms::{
    PlatformParser, element_text, parse_datetime_opt, resolve_platform_url, selector,
};
use crate::text::{normalize_text, parse_offers_count};
use regex::Regex;
use scraper::Html;
use std::collections::HashSet;
use std::sync::LazyLock;

const BASE_URL: &str = "https://khamsat.com";
static REQUEST_ID_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"/(?:community/)?requests/(\d+)").expect("valid khamsat id regex")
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
        let mut detail = JobDetailData::default();

        // Prefer the client's request body inside `topic-main` so longer proposals are excluded.
        let topic_main_sel = selector("section.topic-main .post-text, .topic-main .post-text");
        detail.description = doc
            .select(&topic_main_sel)
            .next()
            .map(element_text)
            .filter(|t| !t.is_empty());

        if detail.description.is_none() {
            // Pick longest non-empty body across legacy Khamsat content selectors.
            let body_sel = selector(
                ".card-body > article.replace_urls, article.replace_urls, [itemprop='articleBody'], .topic-body, .post-body, .content-body, .comment-body, main article",
            );
            detail.description = doc
                .select(&body_sel)
                .map(element_text)
                .filter(|t| !t.is_empty())
                .max_by_key(|t| t.len());
        }

        let category_sel = selector("p.topic-facts a[href*='/requests?category=']");
        detail.category = doc
            .select(&category_sel)
            .next()
            .map(element_text)
            .filter(|t| !t.is_empty());

        let proposals_sel = selector(
            "p.topic-facts a[href*='#proposals'] b.num, p.topic-facts a[href*='#proposals']",
        );
        detail.offers_count = doc
            .select(&proposals_sel)
            .next()
            .and_then(|el| parse_offers_count(&element_text(el)));

        // Khamsat community requests do not carry structured budgets.
        detail.budget_min = None;
        detail.budget_max = None;
        detail.currency = None;

        // Sidebar publish date preferred; fall back to <time datetime="...">.
        let sidebar_sel = selector("#community_sidebar #sidebar, #sidebar");
        let span_title_sel = selector("span[title]");
        let mut sidebar_date = None;
        for sidebar in doc.select(&sidebar_sel) {
            for span in sidebar.select(&span_title_sel) {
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
        } else {
            let time_sel = selector(
                "p.topic-facts time[datetime], time[datetime], time, .meta time, .comment-time",
            );
            if let Some(el) = doc.select(&time_sel).next() {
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
        }

        detail
    }
}

/// Current `/requests` (`<ol id="requests"><li id="request-ID">`) and Dec 2026 `/community/requests`
/// (`<ol id="topics"><li id="topic-ID">`) layouts.
fn parse_modern_topics(doc: &Html) -> Vec<ListingStub> {
    let row_sel = selector("ol#requests li[id^='request-'], ol#topics li[id^='topic-']");
    let title_sel =
        selector("h3.topic-title a[href*='/requests/'], h3.row-name a[href*='/requests/']");
    let pub_time_sel =
        selector("span.when-wide time[datetime], p.meta time[datetime], time[datetime]");
    let category_sel = selector("p.meta a[href*='/requests?category=']");
    let replies_sel = selector(
        "a[href*='#proposals'] b.num, a[href*='#proposals'], a[href*='#replies'] b.num, a[href*='#replies']",
    );

    let mut jobs = Vec::new();
    let mut seen = HashSet::new();

    for row in doc.select(&row_sel) {
        let Some(link) = row.select(&title_sel).next() else {
            continue;
        };
        let Some(url) = resolve_platform_url(BASE_URL, "khamsat.com", link.value().attr("href"))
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

        let time_el = row.select(&pub_time_sel).next();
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
            .select(&category_sel)
            .next()
            .map(element_text)
            .filter(|t| !t.is_empty())
            .or_else(|| Some("community_requests".to_string()));

        let offers_count = row
            .select(&replies_sel)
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
            category,
            skills: Vec::new(),
            offers_count,
            posted_at,
            posted_raw,
        });
    }

    jobs
}

/// Legacy layout (used prior to Dec 2026): `tr.forum_post`.
fn parse_legacy_forum_rows(doc: &Html) -> Vec<ListingStub> {
    let row_sel = selector("tr.forum_post");
    let title_sel = selector(".details-head a[href*='/requests/']");
    let time_sel =
        selector(".details-td li.d-lg-inline-block span[title], .details-td span[title]");

    let mut jobs = Vec::new();
    let mut seen = HashSet::new();

    for row in doc.select(&row_sel) {
        let Some(link) = row.select(&title_sel).next() else {
            continue;
        };
        let Some(url) = resolve_platform_url(BASE_URL, "khamsat.com", link.value().attr("href"))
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

        let time_el = row.select(&time_sel).next();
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
            category: Some("community_requests".to_string()),
            skills: Vec::new(),
            offers_count: None,
            posted_at,
            posted_raw,
        });
    }

    jobs
}

use crate::model::{ClientMetrics, JobAttachment, JobDetailData, ListingStub, Platform};
use crate::platforms::{
    PlatformParser, element_text, parse_datetime_opt, resolve_platform_url, selector,
};
use crate::text::{normalize_text, parse_budget_details, parse_offers_count, parse_project_status};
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
static CLIENT_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/user/([^/?#]+)").expect("valid khamsat client id regex"));
static ATTACHMENTS_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("div.attachments a[href], .attachments a[href]"));
static PROPOSAL_ITEM_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector(
        "#proposals li.note[id^='proposal-'], #proposals li[id^='proposal-'], #proposals ol.notes > li",
    )
});
static PROPOSAL_PRICE_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("#proposals .proposed-service .price, #proposals span.price"));
static LAST_ACTIVITY_TIME_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("span.when-narrow time[datetime], .topic-last time[datetime]"));
static LAST_ACTIVITY_LABEL_SEL: LazyLock<Selector> = LazyLock::new(|| selector("span, p"));
static TIME_DATETIME_SEL: LazyLock<Selector> = LazyLock::new(|| selector("time[datetime]"));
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
        for el in doc.select(&CLIENT_LINK_SEL) {
            let inside_excluded = el
                .ancestors()
                .filter_map(scraper::ElementRef::wrap)
                .any(|a| {
                    a.value().attr("id") == Some("proposals")
                        || a.value().classes().any(|c| c == "site-header")
                });
            if inside_excluded {
                continue;
            }
            if metrics.client_name.is_none() {
                let name = element_text(el);
                if !name.is_empty() {
                    metrics.client_name = Some(name);
                }
            }
            if metrics.client_profile_url.is_none()
                && let Some(profile_url) =
                    resolve_platform_url(&BASE_URL, "khamsat.com", el.value().attr("href"))
            {
                if let Some(caps) = CLIENT_ID_RE.captures(&profile_url) {
                    metrics.client_id = Some(caps[1].to_string());
                }
                metrics.client_profile_url = Some(profile_url);
            }
            if metrics.client_name.is_some() && metrics.client_profile_url.is_some() {
                break;
            }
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

        // Sanitized same-host attachment links inside `div.attachments`.
        let mut attachments = Vec::new();
        let mut seen_att_urls = HashSet::new();
        for el in doc.select(&ATTACHMENTS_SEL) {
            let Some(safe_url) =
                resolve_platform_url(&BASE_URL, "khamsat.com", el.value().attr("href"))
            else {
                continue;
            };
            if !seen_att_urls.insert(safe_url.clone()) {
                continue;
            }
            let name = element_text(el);
            attachments.push(JobAttachment {
                name,
                url: safe_url,
            });
        }
        if !attachments.is_empty() {
            detail.attachments_json = serde_json::to_string(&attachments).ok();
        }

        // Fallback offers count and starting price hints from `#proposals`.
        if detail.offers_count.is_none() {
            let mut seen_proposals = HashSet::new();
            let mut unkeyed_count = 0u32;
            for el in doc.select(&PROPOSAL_ITEM_SEL) {
                if let Some(id) = el
                    .value()
                    .attr("id")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    seen_proposals.insert(id.to_string());
                } else {
                    unkeyed_count += 1;
                }
            }
            let total = seen_proposals.len() as u32 + unkeyed_count;
            if total > 0 {
                detail.offers_count = Some(total);
            }
        }
        if detail.budget_min.is_none() && detail.budget_max.is_none() && detail.budget_raw.is_none()
        {
            let mut usd_min: Option<f64> = None;
            let mut usd_max: Option<f64> = None;
            let mut fallback_raw: Option<(Option<String>, String)> = None;
            for price_el in doc.select(&PROPOSAL_PRICE_SEL) {
                let parsed = parse_budget_details(&element_text(price_el));
                if parsed.currency.as_deref() == Some("USD")
                    && (parsed.min.is_some() || parsed.max.is_some())
                {
                    let lo = parsed.min.or(parsed.max).unwrap();
                    let hi = parsed.max.or(parsed.min).unwrap();
                    usd_min = Some(usd_min.map_or(lo, |cur| cur.min(lo)));
                    usd_max = Some(usd_max.map_or(hi, |cur| cur.max(hi)));
                } else if fallback_raw.is_none()
                    && let Some(raw) = parsed.raw
                {
                    fallback_raw = Some((parsed.currency, raw));
                }
            }
            if let (Some(lo), Some(hi)) = (usd_min, usd_max) {
                detail.budget_min = Some(lo);
                detail.budget_max = Some(hi);
                detail.currency = Some("USD".to_string());
                let fmt = |v: f64| {
                    if (v - v.trunc()).abs() < 1e-9 {
                        format!("{v:.0}")
                    } else {
                        format!("{v:.2}")
                            .trim_end_matches('0')
                            .trim_end_matches('.')
                            .to_string()
                    }
                };
                detail.budget_raw = Some(if (lo - hi).abs() < 1e-9 {
                    format!("تبدأ من ${}", fmt(lo))
                } else {
                    format!("تبدأ من ${} - ${}", fmt(lo), fmt(hi))
                });
            } else if let Some((currency, raw)) = fallback_raw {
                detail.currency = currency;
                detail.budget_raw = Some(raw);
            }
        }

        // Sidebar publish date preferred; fall back to <time datetime="...">.
        let mut sidebar_date = None;
        for sidebar in doc.select(&SIDEBAR_SEL) {
            for span in sidebar.select(&SPAN_TITLE_SEL) {
                let near_publish_label = span
                    .ancestors()
                    .take(4)
                    .filter_map(scraper::ElementRef::wrap)
                    .take_while(|anc| anc.id() != sidebar.id())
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

        let mut last_activity_at = row
            .select(&LAST_ACTIVITY_TIME_SEL)
            .filter_map(|el| parse_datetime_opt(el.value().attr("datetime")))
            .max();
        if last_activity_at.is_none() {
            last_activity_at = row
                .select(&LAST_ACTIVITY_LABEL_SEL)
                .filter(|el| {
                    let norm = normalize_text(&element_text(*el));
                    norm.contains("اخر تفاعل") || norm.contains("اخر تعليق")
                })
                .filter_map(|el| {
                    el.select(&TIME_DATETIME_SEL)
                        .next()
                        .and_then(|t| parse_datetime_opt(t.value().attr("datetime")))
                })
                .max();
        }

        let mut stub = ListingStub::new(Platform::Khamsat, external_id, title, url);
        stub.category = category;
        stub.offers_count = offers_count;
        stub.last_activity_at = last_activity_at;
        stub.posted_at = posted_at;
        stub.posted_raw = posted_raw;
        jobs.push(stub);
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

        let mut stub = ListingStub::new(Platform::Khamsat, external_id, title, url);
        stub.category = Some("community_requests".to_string());
        stub.posted_at = posted_at;
        stub.posted_raw = posted_raw;
        jobs.push(stub);
    }

    jobs
}

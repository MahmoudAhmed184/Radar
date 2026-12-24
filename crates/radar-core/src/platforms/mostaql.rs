use crate::model::{JobDetailData, ListingStub, Platform};
use crate::platforms::{
    PlatformParser, element_text, parse_datetime_opt, resolve_platform_url, selector,
};
use crate::text::{normalize_text, parse_budget, parse_offers_count};
use regex::Regex;
use scraper::{ElementRef, Html, Selector};
use std::collections::HashSet;
use std::sync::LazyLock;
use url::Url;

static BASE_URL: LazyLock<Url> =
    LazyLock::new(|| Url::parse("https://mostaql.com").expect("valid mostaql base url"));
static PROJECT_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/projects?/(\d+)").expect("valid mostaql id regex"));
static ROW_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector("tr.project-row, div.project-row, div.list-group-item, li.project-row")
});
static TR_SEL: LazyLock<Selector> = LazyLock::new(|| selector("tr"));
static TITLE_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector(
        "h2 a[href*='/project/']:not([href*='create']), h2 a[href*='/projects/']:not([href*='create']), a[href*='/project/']:not([href*='create']), a[href*='/projects/']:not([href*='create'])",
    )
});
static LIST_TIME_SEL: LazyLock<Selector> = LazyLock::new(|| selector("time"));
static META_LI_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("ul.list-meta-items li, ul.project__meta li, .project__meta li"));
static BRIEF_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("p.project__brief, .project__brief, .brief"));
static BUDGET_SEL: LazyLock<Selector> = LazyLock::new(|| selector(".budget, td:nth-child(4)"));
static LIST_SKILL_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("a.skill, a.tag, .skills a, .tags a"));
static DETAIL_P_SEL: LazyLock<Selector> = LazyLock::new(|| selector("#projectDetailsTab p"));
static DETAIL_DESC_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".project-post__body, .carda__content, .text-wrapper-div, article"));
static META_ROW_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector(
        "#project-meta-panel .meta-row, .meta-row, tr.meta-row, table.table-meta tr, .meta-item",
    )
});
static META_LABEL_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".meta-label, td:first-child, span:first-child"));
static META_VALUE_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".meta-value, .meta-item-value, td.meta-value, td:last-child"));
static BUDGET_MARKER_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("[data-type='project-budget_range']"));
static BREADCRUMB_CAT_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector("ol.breadcrumb li[data-index='2'] a, .breadcrumb li[data-index='2'] a")
});
static BREADCRUMB_LINK_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector("ol.breadcrumb a[href*='/projects/'], .breadcrumb a[href*='/projects/']")
});
static DETAIL_SKILL_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("a.skill, a.tag, .tags .tag, .skills .tag, .skills a"));
static DETAIL_TIME_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("time[itemprop='datePublished'], #project-meta-panel time, time"));

pub struct MostaqlParser;

impl PlatformParser for MostaqlParser {
    fn platform(&self) -> Platform {
        Platform::Mostaql
    }

    fn listing_url(&self) -> &'static str {
        Platform::Mostaql.listing_url()
    }

    fn parse_listing(&self, html: &str) -> Vec<ListingStub> {
        let doc = Html::parse_document(html);
        let mut jobs = Vec::new();
        let mut seen = HashSet::new();

        for row in doc.select(&ROW_SEL) {
            if let Some(stub) = parse_row(row, &mut seen) {
                jobs.push(stub);
            }
        }

        if jobs.is_empty() {
            for row in doc.select(&TR_SEL) {
                if let Some(stub) = parse_row(row, &mut seen) {
                    jobs.push(stub);
                }
            }
        }

        jobs
    }

    fn parse_detail(&self, html: &str) -> JobDetailData {
        let doc = Html::parse_document(html);
        let mut detail = JobDetailData::default();

        // Description inside #projectDetailsTab paragraphs first, then fallbacks.
        let paras: Vec<String> = doc
            .select(&DETAIL_P_SEL)
            .map(element_text)
            .filter(|t| !t.is_empty())
            .collect();
        if !paras.is_empty() {
            detail.description = Some(paras.join("\n\n"));
        } else {
            detail.description = doc
                .select(&DETAIL_DESC_SEL)
                .map(element_text)
                .filter(|t| !t.is_empty())
                .max_by_key(|t| t.len());
        }

        // Structured metadata rows (label/value).
        for row in doc.select(&META_ROW_SEL) {
            let label = row
                .select(&META_LABEL_SEL)
                .next()
                .map(element_text)
                .unwrap_or_default();
            let value = row
                .select(&META_VALUE_SEL)
                .next()
                .map(element_text)
                .unwrap_or_default();
            let norm_label = normalize_text(&label);
            let norm_row = normalize_text(&element_text(row));

            if norm_label.contains("الميزانيه")
                || norm_label.contains("budget")
                || (norm_label.is_empty() && norm_row.contains("الميزانيه"))
            {
                let (min, max, cur) = parse_budget(&value);
                if min.is_some() || max.is_some() {
                    detail.budget_min = min;
                    detail.budget_max = max;
                    detail.currency = cur;
                }
            } else if norm_label.contains("عدد العروض")
                || norm_label.contains("offers")
                || norm_label.contains("bids")
            {
                detail.offers_count = parse_offers_count(&value);
            } else if (norm_label.contains("تصنيف") || norm_label.contains("category"))
                && !value.is_empty()
            {
                detail.category = Some(value);
            }
        }

        // Explicit legacy budget marker fallback inside #project-meta-panel.
        if detail.budget_min.is_none()
            && detail.budget_max.is_none()
            && let Some(el) = doc.select(&BUDGET_MARKER_SEL).next()
        {
            let (min, max, cur) = parse_budget(&element_text(el));
            detail.budget_min = min;
            detail.budget_max = max;
            detail.currency = cur;
        }

        // Breadcrumb category fallback (e.g. `ol.breadcrumb li[data-index='2'] a`).
        if detail.category.is_none() {
            detail.category = doc
                .select(&BREADCRUMB_CAT_SEL)
                .next()
                .map(element_text)
                .filter(|t| !t.is_empty());
        }
        if detail.category.is_none() {
            for el in doc.select(&BREADCRUMB_LINK_SEL) {
                let href = el.value().attr("href").unwrap_or_default();
                if href.contains("/projects/skill/") {
                    continue;
                }
                let text = element_text(el);
                if !text.is_empty() {
                    detail.category = Some(text);
                    break;
                }
            }
        }

        // Skills / tags.
        let mut seen_skills = HashSet::new();
        for el in doc.select(&DETAIL_SKILL_SEL) {
            let text = element_text(el);
            if !text.is_empty() && seen_skills.insert(text.to_lowercase()) {
                detail.skills.push(text);
            }
        }

        // Publication time.
        if let Some(el) = doc.select(&DETAIL_TIME_SEL).next() {
            let raw = el
                .value()
                .attr("datetime")
                .or_else(|| el.value().attr("title"))
                .map(str::trim)
                .filter(|s| !s.is_empty());
            detail.posted_raw = raw.map(ToOwned::to_owned).or_else(|| {
                let txt = element_text(el);
                (!txt.is_empty()).then_some(txt)
            });
            detail.posted_at = parse_datetime_opt(raw);
        }

        detail
    }
}

fn parse_row(row: ElementRef<'_>, seen: &mut HashSet<String>) -> Option<ListingStub> {
    let link = row.select(&TITLE_SEL).next()?;
    let url = resolve_platform_url(&BASE_URL, "mostaql.com", link.value().attr("href"))?;
    let caps = PROJECT_ID_RE.captures(&url)?;
    let external_id = caps[1].to_string();
    let title = element_text(link);
    if title.is_empty() || !seen.insert(external_id.clone()) {
        return None;
    }

    let excerpt = row
        .select(&BRIEF_SEL)
        .next()
        .map(element_text)
        .filter(|s| !s.is_empty());

    let mut offers_count = None;
    for li in row.select(&META_LI_SEL) {
        let txt = element_text(li);
        let norm = normalize_text(&txt);
        if norm.contains("عرض")
            || norm.contains("عروض")
            || norm.contains("offer")
            || norm.contains("bid")
        {
            offers_count = parse_offers_count(&txt);
            if offers_count.is_some() {
                break;
            }
        }
    }

    let (budget_min, budget_max, currency) = row
        .select(&BUDGET_SEL)
        .next()
        .map(|el| parse_budget(&element_text(el)))
        .unwrap_or((None, None, None));

    let time_el = row.select(&LIST_TIME_SEL).next();
    let posted_raw = time_el.and_then(|el| {
        el.value()
            .attr("datetime")
            .or_else(|| el.value().attr("title"))
            .map(ToOwned::to_owned)
            .or_else(|| {
                let t = element_text(el);
                (!t.is_empty()).then_some(t)
            })
    });
    let posted_at = time_el.and_then(|el| {
        parse_datetime_opt(
            el.value()
                .attr("datetime")
                .or_else(|| el.value().attr("title")),
        )
    });

    let mut skills = Vec::new();
    let mut seen_skills = HashSet::new();
    for el in row.select(&LIST_SKILL_SEL) {
        let s = element_text(el);
        if !s.is_empty() && seen_skills.insert(s.to_lowercase()) {
            skills.push(s);
        }
    }

    Some(ListingStub {
        platform: Platform::Mostaql,
        external_id,
        title,
        url,
        excerpt,
        budget_min,
        budget_max,
        currency,
        category: None,
        skills,
        offers_count,
        posted_at,
        posted_raw,
    })
}

use crate::model::{ClientMetrics, JobDetailData, ListingStub, Platform};
use crate::platforms::{
    PlatformParser, apply_parsed_budget, element_text, parse_datetime_opt, push_unique_skill,
    resolve_platform_url, selector,
};
use crate::text::{
    clean_display_text, normalize_text, parse_budget_details, parse_duration_days,
    parse_offers_count, parse_project_status,
};
use regex::Regex;
use scraper::{Html, Selector};
use serde_json::Value;
use std::collections::HashSet;
use std::sync::LazyLock;
use url::Url;

static BASE_URL: LazyLock<Url> =
    LazyLock::new(|| Url::parse("https://nafezly.com").expect("valid nafezly base url"));
static PROJECT_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/project/(\d+)").expect("valid nafezly id regex"));
static JSON_LD_INDUSTRY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#""industry"\s*:\s*"([^"]+)""#).expect("valid industry regex"));
static JSON_LD_DATE_POSTED_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#""datePosted"\s*:\s*"\s*(\d{4})\s*-\s*(\d{2})\s*-\s*(\d{2})\s*""#)
        .expect("valid datePosted regex")
});
static CARD_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("div.project-box, section.project-box"));
static TITLE_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector(
        "a[href*='/project/'].text-truncate:not([href*='/project/create']), a[href*='/project/']:not([href*='/project/create'])",
    )
});
static DESC_SEL: LazyLock<Selector> = LazyLock::new(|| selector("h3.naskh"));
static SPAN_SEL: LazyLock<Selector> = LazyLock::new(|| selector("span"));
static USD_ICON_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("i.fa-usd-circle, [class*='fa-usd-circle']"));
static BALLOT_ICON_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("i.fa-ballot, [class*='fa-ballot']"));
static CLOCK_ICON_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("i.fa-clock, [class*='fa-clock']"));
static DETAIL_BOX_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("div.main-nafez-box-styles, section.main-nafez-box-styles"));
static H2_P_SEL: LazyLock<Selector> = LazyLock::new(|| selector("h2, p"));
static DIV_ROW_SEL: LazyLock<Selector> = LazyLock::new(|| selector("div.row"));
static DIV_SEL: LazyLock<Selector> = LazyLock::new(|| selector("div"));
static TAG_SEL: LazyLock<Selector> = LazyLock::new(|| selector("a.tag-class"));
static LD_JSON_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("script[type='application/ld+json']"));
static CLIENT_LINK_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("a[data-profile-role='owner'], a[href*='/u/']"));
static CLIENT_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/u/([^/?#]+)").expect("valid nafezly client id regex"));

pub struct NafezlyParser;

impl PlatformParser for NafezlyParser {
    fn platform(&self) -> Platform {
        Platform::Nafezly
    }

    fn listing_url(&self) -> &'static str {
        Platform::Nafezly.listing_url()
    }

    fn parse_listing(&self, html: &str) -> Vec<ListingStub> {
        let doc = Html::parse_document(html);
        let mut jobs = Vec::new();
        let mut seen = HashSet::new();

        for card in doc.select(&CARD_SEL) {
            let Some(link) = card.select(&TITLE_SEL).next() else {
                continue;
            };
            let Some(url) =
                resolve_platform_url(&BASE_URL, "nafezly.com", link.value().attr("href"))
            else {
                continue;
            };
            let Some(caps) = PROJECT_ID_RE.captures(&url) else {
                continue;
            };
            let external_id = caps[1].to_string();
            let title = element_text(link);
            if title.is_empty() || !seen.insert(external_id.clone()) {
                continue;
            }

            let excerpt = card
                .select(&DESC_SEL)
                .next()
                .map(element_text)
                .filter(|s| !s.is_empty());

            let mut stub = ListingStub::new(Platform::Nafezly, external_id, title, url);
            stub.excerpt = excerpt;

            let mut metrics = ClientMetrics::default();
            for client_el in card.select(&CLIENT_LINK_SEL) {
                if metrics.client_name.is_none() {
                    let name = element_text(client_el);
                    if !name.is_empty() {
                        metrics.client_name = Some(name);
                    }
                }
                if metrics.client_profile_url.is_none()
                    && let Some(profile_url) = resolve_platform_url(
                        &BASE_URL,
                        "nafezly.com",
                        client_el.value().attr("href"),
                    )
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
            stub.client_metrics_json = metrics.to_json_if_non_empty();

            for span in card.select(&SPAN_SEL) {
                let text = element_text(span);
                let norm = normalize_text(&text);
                if (stub.budget_min.is_none()
                    && stub.budget_max.is_none()
                    && stub.budget_raw.is_none())
                    && (span.select(&USD_ICON_SEL).next().is_some() || text.contains('$'))
                {
                    apply_parsed_budget(
                        parse_budget_details(&text),
                        &mut stub.budget_min,
                        &mut stub.budget_max,
                        &mut stub.currency,
                        &mut stub.budget_raw,
                    );
                }
                if stub.duration_days.is_none()
                    && let Some(days) = parse_duration_days(&text)
                {
                    stub.duration_days = Some(days);
                    stub.duration_raw = Some(text.clone());
                }
                if stub.offers_count.is_none()
                    && (span.select(&BALLOT_ICON_SEL).next().is_some()
                        || norm.contains("عروض")
                        || norm.contains("عرض"))
                {
                    stub.offers_count = parse_offers_count(&text);
                }
                if stub.posted_raw.is_none()
                    && (span.select(&CLOCK_ICON_SEL).next().is_some() || norm.starts_with("منذ"))
                {
                    stub.posted_raw = Some(text);
                }
            }

            jobs.push(stub);
        }

        jobs
    }

    fn parse_detail(&self, html: &str) -> JobDetailData {
        let doc = Html::parse_document(html);
        let mut detail = JobDetailData::default();
        let mut metrics = ClientMetrics::default();

        for bx in doc.select(&DETAIL_BOX_SEL) {
            let norm = normalize_text(&element_text(bx));
            if detail.description.is_none() && norm.contains("تفاصيل المشروع") {
                let text = bx
                    .select(&H2_P_SEL)
                    .map(element_text)
                    .filter(|t| !t.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n\n");
                if !text.is_empty() {
                    detail.description = Some(text);
                }
            }

            if norm.contains("بطاقه المشروع") {
                for client_el in bx.select(&CLIENT_LINK_SEL) {
                    if metrics.client_name.is_none() {
                        let name = element_text(client_el);
                        if !name.is_empty() {
                            metrics.client_name = Some(name);
                        }
                    }
                    if metrics.client_profile_url.is_none()
                        && let Some(profile_url) = resolve_platform_url(
                            &BASE_URL,
                            "nafezly.com",
                            client_el.value().attr("href"),
                        )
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
                for row in bx.select(&DIV_ROW_SEL) {
                    let cells: Vec<_> = row
                        .children()
                        .filter_map(scraper::ElementRef::wrap)
                        .filter(|el| el.value().name().eq_ignore_ascii_case("div"))
                        .take(2)
                        .collect();
                    if cells.len() < 2 {
                        continue;
                    }
                    let label = normalize_text(&element_text(cells[0]));
                    let value = element_text(cells[1]);
                    if value.is_empty() {
                        continue;
                    }
                    if label.contains("الميزانيه") {
                        apply_parsed_budget(
                            parse_budget_details(&value),
                            &mut detail.budget_min,
                            &mut detail.budget_max,
                            &mut detail.currency,
                            &mut detail.budget_raw,
                        );
                    } else if label.contains("عدد المتقدمين") || label.contains("العروض")
                    {
                        detail.offers_count = parse_offers_count(&value);
                    } else if label.contains("تاريخ النشر") {
                        detail.posted_at = parse_datetime_opt(Some(&value));
                        detail.posted_raw = Some(value);
                    } else if label.contains("حاله المشروع") {
                        detail.project_status = Some(parse_project_status(&value));
                        metrics.project_status_raw = Some(value);
                    } else if label.contains("المده المتاحه") || label.contains("مده التنفيذ")
                    {
                        detail.duration_days = parse_duration_days(&value);
                        detail.duration_raw = Some(value);
                    }
                }
            }
        }

        // Also handle standalone card layout (e.g. col-6 label/value siblings)
        // without re-flattening ancestor container divs.
        if detail.budget_min.is_none() && detail.budget_max.is_none() && detail.budget_raw.is_none()
        {
            for div in doc.select(&DIV_SEL) {
                let has_child_div = div
                    .children()
                    .filter_map(scraper::ElementRef::wrap)
                    .any(|el| el.value().name().eq_ignore_ascii_case("div"));
                if has_child_div {
                    continue;
                }
                if normalize_text(&element_text(div)) != "الميزانيه" {
                    continue;
                }
                let next_div = div
                    .next_siblings()
                    .filter_map(scraper::ElementRef::wrap)
                    .find(|el| el.value().name().eq_ignore_ascii_case("div"));
                if let Some(val_el) = next_div {
                    let val = element_text(val_el);
                    if !val.is_empty() {
                        apply_parsed_budget(
                            parse_budget_details(&val),
                            &mut detail.budget_min,
                            &mut detail.budget_max,
                            &mut detail.currency,
                            &mut detail.budget_raw,
                        );
                        if detail.budget_min.is_some()
                            || detail.budget_max.is_some()
                            || detail.budget_raw.is_some()
                        {
                            break;
                        }
                    }
                }
            }
        }

        detail.client_metrics_json = metrics.to_json_if_non_empty();

        let mut seen = HashSet::new();
        for el in doc.select(&TAG_SEL) {
            push_unique_skill(&mut detail.skills, &mut seen, element_text(el));
        }

        // Extract category and ISO date from JSON-LD (BreadcrumbList / JobPosting),
        // with regex fallback for live JobPosting blocks containing unescaped newlines.
        for script_el in doc.select(&LD_JSON_SEL) {
            let raw: String = script_el.text().collect();
            if let Ok(value) = serde_json::from_str::<Value>(&raw) {
                match value.get("@type").and_then(Value::as_str) {
                    Some("BreadcrumbList") if detail.category.is_none() => {
                        if let Some(items) = value.get("itemListElement").and_then(Value::as_array)
                        {
                            for item in items {
                                let is_specialize = item
                                    .get("item")
                                    .and_then(Value::as_str)
                                    .is_some_and(|u| u.contains("/projects?specialize="));
                                let is_pos_3 =
                                    item.get("position").and_then(Value::as_u64) == Some(3);
                                if (is_specialize || is_pos_3)
                                    && let Some(name) = item.get("name").and_then(Value::as_str)
                                {
                                    let cleaned = clean_display_text(name);
                                    if !cleaned.is_empty() {
                                        detail.category = Some(cleaned);
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    Some("JobPosting") => {
                        if detail.category.is_none()
                            && let Some(industry) = value.get("industry").and_then(Value::as_str)
                        {
                            let cleaned = clean_display_text(industry);
                            if !cleaned.is_empty() {
                                detail.category = Some(cleaned);
                            }
                        }
                        if detail.posted_at.is_none()
                            && let Some(date_raw) = value.get("datePosted").and_then(Value::as_str)
                        {
                            let normalized_date: String =
                                date_raw.chars().filter(|c| !c.is_whitespace()).collect();
                            if let Some(dt) = parse_datetime_opt(Some(&normalized_date)) {
                                detail.posted_at = Some(dt);
                                if detail.posted_raw.is_none() {
                                    detail.posted_raw = Some(normalized_date);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            } else {
                if detail.category.is_none()
                    && let Some(caps) = JSON_LD_INDUSTRY_RE.captures(&raw)
                {
                    let cleaned = clean_display_text(&caps[1]);
                    if !cleaned.is_empty() {
                        detail.category = Some(cleaned);
                    }
                }
                if detail.posted_at.is_none()
                    && let Some(caps) = JSON_LD_DATE_POSTED_RE.captures(&raw)
                {
                    let date_str = format!("{}-{}-{}", &caps[1], &caps[2], &caps[3]);
                    if let Some(dt) = parse_datetime_opt(Some(&date_str)) {
                        detail.posted_at = Some(dt);
                        if detail.posted_raw.is_none() {
                            detail.posted_raw = Some(date_str);
                        }
                    }
                }
            }
        }

        detail
    }
}

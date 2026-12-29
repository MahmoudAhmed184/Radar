use crate::model::{ClientMetrics, JobDetailData, ListingStub, MetricValue, Platform};
use crate::platforms::{
    PlatformParser, apply_parsed_budget, element_text, has_extracted_profile_signals,
    init_profile_metrics, parse_datetime_opt, parse_joined_with_relative, parse_last_seen,
    push_unique_skill, resolve_platform_url, resolve_platform_url_parsed, rss, selector,
};
use crate::scoring::ClientProfileParser;
use crate::text::{
    clean_display_text, fold_digits, normalize_text, parse_budget_details, parse_duration_days,
    parse_metric_percent, parse_offers_count, parse_project_status,
};
use chrono::{DateTime, Utc};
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
static RSS_PROJECT_PATH_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^/project/(\d+)(?:[/-]|$)").expect("valid nafezly rss path re"));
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

fn canonicalize_nafezly_rss_link(raw_link: &str) -> Option<(String, String)> {
    let mut url = resolve_platform_url_parsed(&BASE_URL, "nafezly.com", Some(raw_link))?;
    let path = url.path();
    if path.contains("/create") {
        return None;
    }
    let caps = RSS_PROJECT_PATH_RE.captures(path)?;
    let external_id = caps[1].to_string();
    url.set_query(None);
    url.set_fragment(None);
    Some((external_id, url.into()))
}

pub struct NafezlyParser;

impl PlatformParser for NafezlyParser {
    fn platform(&self) -> Platform {
        Platform::Nafezly
    }

    fn listing_url(&self) -> &'static str {
        Platform::Nafezly.listing_url()
    }

    fn parse_rss(&self, xml: &str) -> Result<Vec<ListingStub>, String> {
        rss::parse_rss_items(Platform::Nafezly, xml, canonicalize_nafezly_rss_link)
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

static PROFILE_BANNER_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("#profile-banner-content"));
static PROFILE_NAME_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("#profile-banner-content h1"));
static PROFILE_META_H3_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("#profile-banner-content h3"));
static PROFILE_BADGE_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("span.nafezly-badge-style[data-content]"));
static PROFILE_STATS_HEADING_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".main-nafez-box-styles h6"));
static PROFILE_TR_SEL: LazyLock<Selector> = LazyLock::new(|| selector("tbody tr"));
static PROFILE_TD_SEL: LazyLock<Selector> = LazyLock::new(|| selector("td"));
static PROFILE_STAR_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".fa-star, .fa-star-half, .fa-star-half-alt"));
static PROFILE_PROGRESS_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".progress-bar[aria-valuenow]"));
static PROFILE_PROJECTS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d+)\s*(?:مشاريع|مشروع)").expect("valid nafezly projects re"));

pub struct NafezlyClientProfileParser;

impl ClientProfileParser for NafezlyClientProfileParser {
    fn platform(&self) -> Platform {
        Platform::Nafezly
    }

    fn parse_profile(&self, client_id: &str, html: &str) -> Option<ClientMetrics> {
        self.parse_profile_at(client_id, html, Utc::now())
    }

    fn parse_profile_at(
        &self,
        client_id: &str,
        html: &str,
        now: DateTime<Utc>,
    ) -> Option<ClientMetrics> {
        let mut metrics = init_profile_metrics(Platform::Nafezly, client_id)?;
        let doc = Html::parse_document(html);
        let stats_box = doc
            .select(&PROFILE_STATS_HEADING_SEL)
            .find(|h| {
                let norm = normalize_text(&element_text(*h));
                norm == "احصاييات" || norm.contains("احصاييات")
            })
            .and_then(|h| {
                h.ancestors()
                    .filter_map(scraper::ElementRef::wrap)
                    .find(|a| a.value().classes().any(|c| c == "main-nafez-box-styles"))
            });
        if doc.select(&PROFILE_BANNER_SEL).next().is_none() && stats_box.is_none() {
            return None;
        }

        if let Some(el) = doc.select(&PROFILE_NAME_SEL).next() {
            let name = element_text(el);
            if !name.is_empty() {
                metrics.client_name = Some(name);
            }
        }
        if let Some(h3) = doc.select(&PROFILE_META_H3_SEL).next() {
            let mut after_marker = false;
            let mut country_parts = Vec::new();
            for node in h3.children() {
                if let Some(el) = scraper::ElementRef::wrap(node) {
                    if el.value().classes().any(|c| c == "fa-map-marker-alt") {
                        after_marker = true;
                    } else if after_marker {
                        break;
                    }
                } else if after_marker && let Some(txt) = node.value().as_text() {
                    let cleaned = clean_display_text(txt);
                    if !cleaned.is_empty() {
                        country_parts.push(cleaned);
                    }
                }
            }
            let country = country_parts.join(" ");
            if !country.is_empty() {
                metrics.client_country = Some(country);
            }
        }

        for badge in doc.select(&PROFILE_BADGE_SEL) {
            let Some(raw) = badge.value().attr("data-content") else {
                continue;
            };
            let norm = normalize_text(raw);
            if norm.contains("توثيق حسابه") {
                metrics.identity_verified = Some(true);
            } else if norm.contains("شحن حسابه") {
                metrics.payment_verified = Some(true);
            } else if norm.contains("صاحب اعمال مميز") {
                metrics.buyer_level = Some(clean_display_text(raw));
            }
        }

        if let Some(bx) = stats_box {
            for tr in bx.select(&PROFILE_TR_SEL) {
                let cells: Vec<_> = tr.select(&PROFILE_TD_SEL).take(2).collect();
                if cells.len() < 2 {
                    continue;
                }
                let label = normalize_text(&element_text(cells[0]));
                let value_el = cells[1];
                let value = element_text(value_el);

                if label.contains("التقييمات") || label.contains("ratings") {
                    let mut star_icons = 0u32;
                    let mut star_score = 0.0f64;
                    for star in value_el.select(&PROFILE_STAR_SEL) {
                        star_icons += 1;
                        let is_half = star
                            .value()
                            .classes()
                            .any(|c| c == "fa-star-half" || c == "fa-star-half-alt");
                        let is_solid = star
                            .value()
                            .classes()
                            .any(|c| c == "fas" || c == "fa-solid");
                        if is_half {
                            star_score += 0.5;
                        } else if is_solid {
                            star_score += 1.0;
                        }
                    }
                    if star_icons > 0 {
                        if star_score > 0.0 {
                            metrics.rating = MetricValue::Value(star_score.clamp(0.0, 5.0));
                        } else {
                            metrics.rating = MetricValue::NotCalculated;
                        }
                    }
                } else if label.contains("توظيف") && label.contains("صاحب مشاريع") {
                    let folded = fold_digits(&value);
                    if let Some(caps) = PROFILE_PROJECTS_RE.captures(&folded)
                        && let Ok(n) = caps[1].parse::<u32>()
                    {
                        metrics.completed_projects = MetricValue::Value(n);
                    }
                } else if label.contains("اتمام الصفقات") && label.contains("صاحب مشاريع")
                {
                    let pct = value_el
                        .select(&PROFILE_PROGRESS_SEL)
                        .next()
                        .and_then(|pb| pb.value().attr("aria-valuenow"))
                        .and_then(|raw| raw.trim().parse::<f64>().ok())
                        .filter(|v| v.is_finite() && (0.0..=100.0).contains(v))
                        .map(MetricValue::Value)
                        .unwrap_or_else(|| parse_metric_percent(&value));
                    if !pct.is_missing() {
                        metrics.hiring_rate = pct;
                    }
                } else if label.contains("انشاء الحساب") || label.contains("تاريخ التسجيل")
                {
                    if !value.is_empty() {
                        metrics.client_joined_at = parse_joined_with_relative(&value, now);
                        metrics.client_joined = Some(value);
                    }
                } else if (label.contains("اخر تواجد") || label.contains("last seen"))
                    && !value.is_empty()
                {
                    metrics.last_seen_at = parse_last_seen(&value, now);
                }
            }
        }

        has_extracted_profile_signals(&metrics).then_some(metrics)
    }
}

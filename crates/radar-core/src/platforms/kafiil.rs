use crate::model::{
    ClientMetrics, JobDetailData, ListingStub, MetricValue, Platform, ProjectStatus,
};
use crate::platforms::{
    PlatformParser, element_text, parse_datetime_opt, resolve_platform_url, selector,
};
use crate::text::{
    clean_display_text, normalize_text, parse_budget_details, parse_duration_days,
    parse_offers_count, parse_project_status,
};
use regex::Regex;
use scraper::{Html, Selector};
use std::collections::HashSet;
use std::sync::LazyLock;
use url::Url;

static BASE_URL: LazyLock<Url> =
    LazyLock::new(|| Url::parse("https://kafiil.com").expect("valid kafiil base url"));
static PROJECT_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/project/(\d+)").expect("valid kafiil id regex"));
static CARD_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("#projects div.project-box, div.project-box"));
static LINK_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("a.name[href*='/project/'], a[href*='/project/']"));
static PRICE_SEL: LazyLock<Selector> = LazyLock::new(|| selector("p.price"));
static EXCERPT_SEL: LazyLock<Selector> = LazyLock::new(|| selector("p.info-content"));
static HASHTAG_SEL: LazyLock<Selector> = LazyLock::new(|| selector("a.hashtag"));
static SPAN_SEL: LazyLock<Selector> = LazyLock::new(|| selector("span.text, span"));
static CLOCK_SEL: LazyLock<Selector> = LazyLock::new(|| selector("i.fa-clock"));
static OFFERS_ICON_SEL: LazyLock<Selector> = LazyLock::new(|| selector("i.fa-hand-holding-usd"));
static BLOCK_SEL: LazyLock<Selector> = LazyLock::new(|| selector("div.block"));
static BLOCK_HEAD_SEL: LazyLock<Selector> = LazyLock::new(|| selector(".block-head"));
static PAD_P_SEL: LazyLock<Selector> = LazyLock::new(|| selector("div.has-padding p"));
static TABLE_ROW_SEL: LazyLock<Selector> = LazyLock::new(|| selector("table.info-table tr"));
static TD_SEL: LazyLock<Selector> = LazyLock::new(|| selector("td"));
static CAT_SEL: LazyLock<Selector> = LazyLock::new(|| selector("a[href*='category_id=']"));
static SPAN_TITLE_SEL: LazyLock<Selector> = LazyLock::new(|| selector("span[title]"));
static STATUS_TAG_SEL: LazyLock<Selector> = LazyLock::new(|| selector("span.tag"));
static CURRENT_STEP_TITLE_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".steps .step.current .title, .steps .step.closed .title"));
static OWNER_NAME_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".user-info-row .info a.name"));

pub struct KafiilParser;

impl PlatformParser for KafiilParser {
    fn platform(&self) -> Platform {
        Platform::Kafiil
    }

    fn listing_url(&self) -> &'static str {
        Platform::Kafiil.listing_url()
    }

    fn parse_listing(&self, html: &str) -> Vec<ListingStub> {
        let doc = Html::parse_document(html);
        let mut jobs = Vec::new();
        let mut seen = HashSet::new();

        for card in doc.select(&CARD_SEL) {
            let Some(link) = card.select(&LINK_SEL).next() else {
                continue;
            };
            let Some(url) =
                resolve_platform_url(&BASE_URL, "kafiil.com", link.value().attr("href"))
            else {
                continue;
            };
            let Some(caps) = PROJECT_ID_RE.captures(&url) else {
                continue;
            };
            let external_id = caps[1].to_string();

            // Strip inner status badge (<span class="tag">مفتوح</span>) text from title.
            let title_parts: Vec<String> = link
                .children()
                .filter_map(|node| node.value().as_text().map(|t| t.to_string()))
                .collect();
            let raw_title = if title_parts.is_empty() {
                element_text(link)
            } else {
                title_parts.join(" ")
            };
            let title = clean_display_text(&raw_title);
            if title.is_empty() || !seen.insert(external_id.clone()) {
                continue;
            }

            let budget = card
                .select(&PRICE_SEL)
                .next()
                .map(|el| parse_budget_details(&element_text(el)))
                .unwrap_or_default();

            let mut metrics = ClientMetrics::default();
            let project_status = link
                .select(&STATUS_TAG_SEL)
                .next()
                .or_else(|| card.select(&STATUS_TAG_SEL).next())
                .and_then(|el| {
                    let raw = element_text(el);
                    if raw.is_empty() {
                        None
                    } else {
                        let status = parse_project_status(&raw);
                        metrics.project_status_raw = Some(raw);
                        Some(status)
                    }
                });

            let excerpt = card
                .select(&EXCERPT_SEL)
                .next()
                .map(element_text)
                .filter(|s| !s.is_empty());

            let mut skills = Vec::new();
            let mut seen_skills = HashSet::new();
            for tag_el in card.select(&HASHTAG_SEL) {
                let tag = element_text(tag_el);
                if !tag.is_empty() && seen_skills.insert(tag.to_lowercase()) {
                    skills.push(tag);
                }
            }

            let mut posted_raw = None;
            let mut offers_count = None;
            for span in card.select(&SPAN_SEL) {
                if posted_raw.is_none() && span.select(&CLOCK_SEL).next().is_some() {
                    let txt = element_text(span);
                    if !txt.is_empty() {
                        posted_raw = Some(txt);
                    }
                }
                if offers_count.is_none() && span.select(&OFFERS_ICON_SEL).next().is_some() {
                    offers_count = parse_offers_count(&element_text(span));
                }
            }

            jobs.push(ListingStub {
                platform: Platform::Kafiil,
                external_id,
                title,
                url,
                excerpt,
                budget_min: budget.min,
                budget_max: budget.max,
                currency: budget.currency,
                budget_raw: budget.raw,
                category: None,
                skills,
                offers_count,
                project_type: None,
                renew_every: None,
                renew_raw: None,
                duration_raw: None,
                duration_days: None,
                project_status,
                client_metrics_json: metrics.to_json_if_non_empty(),
                is_pinned: false,
                posted_at: None,
                posted_raw,
            });
        }

        jobs
    }

    fn parse_detail(&self, html: &str) -> JobDetailData {
        let doc = Html::parse_document(html);
        let mut detail = JobDetailData::default();
        let mut metrics = ClientMetrics::default();

        // Bound project description to the block headed by "تفاصيل المشروع"
        // so competing bids/comments never leak into the description.
        let mut table_date: Option<String> = None;
        let mut has_started_work = false;
        let mut has_completed = false;

        for block in doc.select(&BLOCK_SEL) {
            let heading = block
                .select(&BLOCK_HEAD_SEL)
                .next()
                .map(|el| normalize_text(&element_text(el)))
                .unwrap_or_else(|| normalize_text(&element_text(block)));
            if detail.description.is_none() && heading.contains("تفاصيل المشروع") {
                let paras: Vec<String> = block
                    .select(&PAD_P_SEL)
                    .map(element_text)
                    .filter(|p| !p.is_empty())
                    .collect();
                if !paras.is_empty() {
                    detail.description = Some(paras.join("\n\n"));
                }
            }

            if metrics.client_name.is_none()
                && heading.contains("صاحب المشروع")
                && let Some(name) = block
                    .select(&OWNER_NAME_SEL)
                    .map(element_text)
                    .find(|t| !t.is_empty())
            {
                metrics.client_name = Some(name);
            }

            if heading.contains("معلومات المشروع") {
                for tr in block.select(&TABLE_ROW_SEL) {
                    let cells: Vec<_> = tr.select(&TD_SEL).take(2).collect();
                    if cells.len() < 2 {
                        continue;
                    }
                    let label = normalize_text(&element_text(cells[0]));
                    let value = element_text(cells[1]);
                    if label.contains("الميزانيه") {
                        let budget = parse_budget_details(&value);
                        if budget.min.is_some() || budget.max.is_some() {
                            detail.budget_min = budget.min;
                            detail.budget_max = budget.max;
                            detail.currency = budget.currency;
                            detail.budget_raw = budget.raw;
                        } else if budget.raw.is_some() {
                            detail.currency = budget.currency;
                            detail.budget_raw = budget.raw;
                        }
                    } else if label.contains("متوسط العروض") {
                        let avg = parse_budget_details(&value);
                        if let Some(amount) = avg.min.or(avg.max) {
                            metrics.avg_offer_amount = MetricValue::Value(amount);
                        }
                    } else if label.contains("عدد العروض") {
                        detail.offers_count = parse_offers_count(&value);
                    } else if label.contains("مده المشروع") && !value.is_empty() {
                        detail.duration_days = parse_duration_days(&value);
                        detail.duration_raw = Some(value);
                    } else if label.contains("حاله المشروع") && !value.is_empty() {
                        detail.project_status = Some(parse_project_status(&value));
                        metrics.project_status_raw = Some(value);
                    } else if label.contains("اكتمل في") {
                        // Live Kafiil completed detail pages omit `<span class="tag">` and instead
                        // emit `إكتمل فى` in `table.info-table`.
                        has_completed = true;
                    } else if label.contains("تم بدا العمل") {
                        // Live Kafiil in-progress detail pages omit `<span class="tag">` and emit
                        // `تم بدأ العمل` without `إكتمل فى` in `table.info-table`.
                        has_started_work = true;
                    } else if label.contains("تاريخ النشر") && !value.is_empty() {
                        table_date = Some(value);
                    }
                }
            }
        }

        // Opportunistic status extraction on Kafiil detail pages:
        // 1. `<span class="tag">` badge (present on open pages),
        // 2. `.steps .step.current` / `.step.closed` stepper (e.g. `تم الإلغاء`, `مرحلة الإستلام`),
        // 3. `table.info-table` lifecycle timestamps (`إكتمل فى` > `تم بدأ العمل`).
        if detail.project_status.is_none()
            && let Some(el) = doc.select(&STATUS_TAG_SEL).next()
        {
            let raw = element_text(el);
            if !raw.is_empty() {
                detail.project_status = Some(parse_project_status(&raw));
                metrics.project_status_raw = Some(raw);
            }
        }
        if detail.project_status.is_none()
            && let Some(el) = doc.select(&CURRENT_STEP_TITLE_SEL).next()
        {
            let raw = element_text(el);
            let mapped = parse_project_status(&raw);
            if mapped != ProjectStatus::Unknown {
                detail.project_status = Some(mapped);
                metrics.project_status_raw = Some(raw);
            }
        }
        if detail.project_status.is_none() {
            if has_completed {
                detail.project_status = Some(ProjectStatus::Completed);
                metrics.project_status_raw = Some("مكتمل".to_string());
            } else if has_started_work {
                detail.project_status = Some(ProjectStatus::InProgress);
                metrics.project_status_raw = Some("قيد التنفيذ".to_string());
            }
        }

        detail.client_metrics_json = metrics.to_json_if_non_empty();

        if let Some(cat_el) = doc.select(&CAT_SEL).next() {
            let cat = element_text(cat_el);
            if !cat.is_empty() {
                detail.category = Some(cat);
            }
        }

        let mut seen = HashSet::new();
        for el in doc.select(&HASHTAG_SEL) {
            let tag = element_text(el);
            if !tag.is_empty() && seen.insert(tag.to_lowercase()) {
                detail.skills.push(tag);
            }
        }

        for span in doc.select(&SPAN_TITLE_SEL) {
            if span.select(&CLOCK_SEL).next().is_some()
                && let Some(title) = span.value().attr("title")
            {
                let trimmed = title.trim();
                if !trimmed.is_empty() {
                    detail.posted_raw = Some(trimmed.to_string());
                    detail.posted_at = parse_datetime_opt(Some(trimmed));
                    break;
                }
            }
        }

        if let Some(raw) = table_date {
            if detail.posted_at.is_none() {
                detail.posted_at = parse_datetime_opt(Some(&raw));
            }
            if detail.posted_raw.is_none() {
                detail.posted_raw = Some(raw);
            }
        }

        detail
    }
}

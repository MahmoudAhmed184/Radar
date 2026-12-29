use crate::model::{
    ClientMetrics, JobDetailData, ListingStub, MetricValue, Platform, ProjectStatus,
};
use crate::platforms::{
    PlatformParser, apply_parsed_budget, element_text, has_extracted_profile_signals,
    init_profile_metrics, parse_datetime_opt, parse_joined_with_relative, parse_last_seen,
    push_unique_skill, resolve_platform_url, resolve_platform_url_parsed, selector,
};
use crate::scoring::ClientProfileParser;
use crate::text::{
    clean_display_text, fold_digits, normalize_text, parse_budget_details, parse_duration_days,
    parse_metric_percent, parse_metric_u32, parse_offers_count, parse_project_status,
};
use chrono::{DateTime, Utc};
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
static OWNER_LINK_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".user-info-row a[href*='/u/']"));
static LIST_CLIENT_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("a.user[href*='/u/'], a.name[href*='/u/'], a[href*='/u/']"));
static CLIENT_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/u/([^/?#]+)").expect("valid kafiil client id regex"));
static VIEWS_NUM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d+)").expect("valid kafiil views regex"));

pub struct KafiilParser;

impl PlatformParser for KafiilParser {
    fn platform(&self) -> Platform {
        Platform::Kafiil
    }

    fn listing_url(&self) -> &'static str {
        Platform::Kafiil.listing_url()
    }

    fn paginated_listing_url(&self, page: u32) -> Option<String> {
        match page {
            0 => None,
            1 => Some(self.listing_url().to_string()),
            n => Some(format!("{}?page={n}", self.listing_url())),
        }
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
            let mut raw_title = String::new();
            for node in link.children() {
                if let Some(t) = node.value().as_text() {
                    if !raw_title.is_empty() {
                        raw_title.push(' ');
                    }
                    raw_title.push_str(t);
                }
            }
            let title = if raw_title.is_empty() {
                element_text(link)
            } else {
                clean_display_text(&raw_title)
            };
            if title.is_empty() || !seen.insert(external_id.clone()) {
                continue;
            }

            let budget = card
                .select(&PRICE_SEL)
                .next()
                .map(|el| parse_budget_details(&element_text(el)))
                .unwrap_or_default();

            let mut metrics = ClientMetrics::default();
            for client_el in card.select(&LIST_CLIENT_SEL) {
                if metrics.client_name.is_none() {
                    let name = element_text(client_el);
                    if !name.is_empty() {
                        metrics.client_name = Some(name);
                    }
                }
                if metrics.client_profile_url.is_none()
                    && let Some(profile_url) = resolve_platform_url(
                        &BASE_URL,
                        "kafiil.com",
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
                push_unique_skill(&mut skills, &mut seen_skills, element_text(tag_el));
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

            let mut stub = ListingStub::new(Platform::Kafiil, external_id, title, url);
            stub.excerpt = excerpt;
            stub.budget_min = budget.min;
            stub.budget_max = budget.max;
            stub.currency = budget.currency;
            stub.budget_raw = budget.raw;
            stub.skills = skills;
            stub.offers_count = offers_count;
            stub.project_status = project_status;
            stub.client_metrics_json = metrics.to_json_if_non_empty();
            stub.posted_raw = posted_raw;
            jobs.push(stub);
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
                && let Some(owner_el) = block.select(&OWNER_NAME_SEL).next()
            {
                let name = element_text(owner_el);
                if !name.is_empty() {
                    metrics.client_name = Some(name);
                }
                if let Some(profile_url) =
                    resolve_platform_url(&BASE_URL, "kafiil.com", owner_el.value().attr("href"))
                {
                    if let Some(caps) = CLIENT_ID_RE.captures(&profile_url) {
                        metrics.client_id = Some(caps[1].to_string());
                    }
                    metrics.client_profile_url = Some(profile_url);
                }
            }
            if metrics.client_profile_url.is_none()
                && heading.contains("صاحب المشروع")
                && let Some(link_el) = block.select(&OWNER_LINK_SEL).next()
                && let Some(profile_url) =
                    resolve_platform_url(&BASE_URL, "kafiil.com", link_el.value().attr("href"))
            {
                if let Some(caps) = CLIENT_ID_RE.captures(&profile_url) {
                    metrics.client_id = Some(caps[1].to_string());
                }
                metrics.client_profile_url = Some(profile_url);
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
                        apply_parsed_budget(
                            parse_budget_details(&value),
                            &mut detail.budget_min,
                            &mut detail.budget_max,
                            &mut detail.currency,
                            &mut detail.budget_raw,
                        );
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
                    } else if label.contains("المبلغ المتفق عليه") {
                        let parsed = parse_budget_details(&value);
                        detail.agreed_price = parsed.min.or(parsed.max);
                    } else if label.contains("المده المتفق عليها") {
                        detail.agreed_duration_days = parse_duration_days(&value);
                    } else if label.contains("المشاهدات") {
                        let folded: String =
                            fold_digits(&value).chars().filter(|c| *c != ',').collect();
                        detail.views_count = VIEWS_NUM_RE
                            .captures(&folded)
                            .and_then(|caps| caps[1].parse::<u32>().ok());
                    } else if label.contains("اكتمل في") {
                        // Live Kafiil completed detail pages omit `<span class="tag">` and instead
                        // emit `إكتمل فى` in `table.info-table`.
                        has_completed = true;
                        detail.completed_at = parse_datetime_opt(Some(&value));
                    } else if label.contains("تم بدا العمل") {
                        // Live Kafiil in-progress detail pages omit `<span class="tag">` and emit
                        // `تم بدأ العمل` without `إكتمل فى` in `table.info-table`.
                        has_started_work = true;
                        detail.work_started_at = parse_datetime_opt(Some(&value));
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
            if let Some(cat_url) =
                resolve_platform_url_parsed(&BASE_URL, "kafiil.com", cat_el.value().attr("href"))
            {
                detail.category_id = cat_url
                    .query_pairs()
                    .find(|(k, _)| k == "category_id")
                    .and_then(|(_, v)| v.trim().parse::<u32>().ok());
            }
        }

        let mut seen = HashSet::new();
        for el in doc.select(&HASHTAG_SEL) {
            push_unique_skill(&mut detail.skills, &mut seen, element_text(el));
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

static PROFILE_COL_SEL: LazyLock<Selector> = LazyLock::new(|| selector(".user-info-column"));
static PROFILE_NAME_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".user-info-column p.name a.black-anchor, .user-info-column p.name"));
static PROFILE_INFO_P_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".user-info-column p.info-content"));
static PROFILE_SPAN_SEL: LazyLock<Selector> = LazyLock::new(|| selector("span"));
static PROFILE_B_SEL: LazyLock<Selector> = LazyLock::new(|| selector("b"));
static PROFILE_THEME_SPAN_SEL: LazyLock<Selector> = LazyLock::new(|| selector("span.theme-color"));
static PROFILE_FLAG_SEL: LazyLock<Selector> = LazyLock::new(|| selector(".user-info-column i.fi"));
static PROFILE_STARS_TEXT_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".user-info-column .stars .small-text"));
static PROFILE_HINT_TEXT_SEL: LazyLock<Selector> = LazyLock::new(|| selector(".hint-text"));
static PROFILE_VERIF_CONTAINER_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".confirm-user-data"));
static PROFILE_VERIF_LINE_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".confirm-user-data a.line"));
static PROFILE_VERIF_TITLE_SEL: LazyLock<Selector> = LazyLock::new(|| selector(".title"));
static PROFILE_VERIF_AVATAR_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".user-info-column img[src*='verified.svg']"));
static PROFILE_STATS_TABLE_SEL: LazyLock<Selector> = LazyLock::new(|| selector("table.info-table"));
static PROFILE_FLOAT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d+(?:\.\d+)?)").expect("valid kafiil float regex"));
static PROFILE_COUNT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d+)").expect("valid kafiil count regex"));

pub struct KafiilClientProfileParser;

impl ClientProfileParser for KafiilClientProfileParser {
    fn platform(&self) -> Platform {
        Platform::Kafiil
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
        let mut metrics = init_profile_metrics(Platform::Kafiil, client_id)?;
        let doc = Html::parse_document(html);
        if doc.select(&PROFILE_COL_SEL).next().is_none()
            && doc.select(&PROFILE_VERIF_CONTAINER_SEL).next().is_none()
            && doc.select(&PROFILE_STATS_TABLE_SEL).next().is_none()
        {
            return None;
        }

        if let Some(el) = doc.select(&PROFILE_NAME_SEL).next() {
            let name = element_text(el);
            if !name.is_empty() {
                metrics.client_name = Some(name);
            }
        }
        if let Some(flag) = doc.select(&PROFILE_FLAG_SEL).next() {
            let country = flag
                .value()
                .attr("data-original-title")
                .or_else(|| flag.value().attr("title"))
                .map(clean_display_text)
                .filter(|s| !s.is_empty());
            if country.is_some() {
                metrics.client_country = country;
            }
        }

        for p in doc.select(&PROFILE_INFO_P_SEL) {
            for sp in p.select(&PROFILE_SPAN_SEL) {
                let raw = element_text(sp);
                let norm = normalize_text(&raw);
                if metrics.buyer_level.is_none()
                    && (norm.contains("مشتري مستوي") || norm.contains("buyer level"))
                {
                    let level = sp
                        .select(&PROFILE_B_SEL)
                        .next()
                        .map(element_text)
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            raw.split_once(':')
                                .map(|(_, rest)| clean_display_text(rest))
                                .filter(|s| !s.is_empty())
                        });
                    if level.is_some() {
                        metrics.buyer_level = level;
                    }
                }
            }
            if metrics.last_seen_at.is_none() {
                let p_norm = normalize_text(&element_text(p));
                if p_norm.contains("اخر ظهور") || p_norm.contains("last seen") {
                    let seen_raw = p
                        .select(&PROFILE_THEME_SPAN_SEL)
                        .next()
                        .map(element_text)
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            element_text(p)
                                .split_once(':')
                                .map(|(_, rest)| clean_display_text(rest))
                                .filter(|s| !s.is_empty())
                        });
                    if let Some(raw) = seen_raw {
                        metrics.last_seen_at = parse_last_seen(&raw, now);
                    }
                }
            }
        }

        if let Some(stars_el) = doc.select(&PROFILE_STARS_TEXT_SEL).next() {
            let count = stars_el
                .select(&PROFILE_HINT_TEXT_SEL)
                .next()
                .and_then(|el| {
                    let folded = fold_digits(&element_text(el));
                    PROFILE_COUNT_RE
                        .captures(&folded)
                        .and_then(|c| c[1].parse::<u32>().ok())
                });
            let mut rating_text = String::new();
            for node in stars_el.children() {
                if let Some(t) = node.value().as_text() {
                    rating_text.push_str(t);
                }
            }
            let rating_folded = fold_digits(&rating_text);
            let rating = PROFILE_FLOAT_RE
                .captures(&rating_folded)
                .and_then(|c| c[1].parse::<f64>().ok())
                .filter(|v| v.is_finite() && (0.0..=5.0).contains(v));
            if let Some(cnt) = count {
                metrics.rating_count = MetricValue::Value(cnt);
                if cnt == 0 {
                    metrics.rating = MetricValue::NotCalculated;
                } else if let Some(r) = rating {
                    metrics.rating = MetricValue::Value(r);
                }
            } else if let Some(r) = rating
                && r > 0.0
            {
                metrics.rating = MetricValue::Value(r);
            }
        }

        for tr in doc.select(&TABLE_ROW_SEL) {
            let cells: Vec<_> = tr.select(&TD_SEL).take(2).collect();
            if cells.len() < 2 {
                continue;
            }
            let label = normalize_text(&element_text(cells[0]));
            let value = element_text(cells[1]);
            if value.is_empty() {
                continue;
            }
            if label.contains("تاريخ التسجيل") || label.contains("joined") {
                metrics.client_joined_at = parse_joined_with_relative(&value, now);
                metrics.client_joined = Some(value);
            } else if (label.contains("اخر ظهور") || label.contains("last seen"))
                && metrics.last_seen_at.is_none()
            {
                metrics.last_seen_at = parse_last_seen(&value, now);
            } else if label.contains("معدل التوظيف") || label.contains("hiring rate") {
                metrics.hiring_rate = parse_metric_percent(&value);
            } else if label.contains("المشاريع المكتمله") || label.contains("المشاريع المنشوره")
            {
                metrics.completed_projects = parse_metric_u32(&value);
            }
        }

        for line in doc.select(&PROFILE_VERIF_LINE_SEL) {
            let verified = line.value().classes().any(|c| c == "checked");
            let title = line
                .select(&PROFILE_VERIF_TITLE_SEL)
                .next()
                .map(|el| normalize_text(&element_text(el)))
                .unwrap_or_default();
            if title.contains("الهاتف") || title.contains("الجوال") || title.contains("phone")
            {
                metrics.phone_verified = Some(verified);
            } else if title.contains("الهويه") || title.contains("identity") {
                metrics.identity_verified = Some(verified);
            } else if title.contains("البريد") || title.contains("email") {
                metrics.email_verified = Some(verified);
            }
        }
        if metrics.identity_verified.is_none()
            && doc.select(&PROFILE_VERIF_AVATAR_SEL).next().is_some()
        {
            metrics.identity_verified = Some(true);
        }

        has_extracted_profile_signals(&metrics).then_some(metrics)
    }
}

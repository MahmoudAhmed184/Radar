use crate::model::{ClientMetrics, JobDetailData, ListingStub, MetricValue, Platform, ProjectType};
use crate::platforms::{
    PlatformParser, apply_parsed_budget, element_text, has_extracted_profile_signals,
    init_profile_metrics, parse_datetime_opt, parse_joined_with_relative, parse_last_seen,
    push_unique_skill, resolve_platform_url, resolve_platform_url_parsed, rss, selector,
};
use crate::scoring::ClientProfileParser;
use crate::text::{
    normalize_text, parse_budget_details, parse_client_joined_date, parse_duration_days,
    parse_metric_percent, parse_metric_u32, parse_offers_count, parse_project_status,
    parse_project_type_label, parse_renewal_period,
};
use chrono::{DateTime, Utc};
use regex::Regex;
use scraper::{ElementRef, Html, Selector};
use std::collections::HashSet;
use std::sync::LazyLock;
use url::Url;

static BASE_URL: LazyLock<Url> =
    LazyLock::new(|| Url::parse("https://mostaql.com").expect("valid mostaql base url"));
static PROJECT_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/projects?/(\d+)").expect("valid mostaql id regex"));
static RSS_GO_PATH_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^/go/(\d+)/?$").expect("valid mostaql rss go regex"));
static RSS_PROJECT_PATH_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^/projects?/(\d+)(?:[/-]|$)").expect("valid mostaql rss path re")
});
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
static PROJECT_TYPE_MARKER_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("[data-type='project-type'], [data-type='project-contract_type']"));
static RENEW_MARKER_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("[data-type='project-renew_every'], [data-type='project-renew']"));
static STATUS_BADGE_SEL: LazyLock<Selector> = LazyLock::new(|| {
    selector(
        "[data-type='project-status'], .label-prj-open, .label-prj-processing, .label-prj-closed, .label-prj-completed, .label-prj-canceled, .label-prj-private, [class*='label-prj-']",
    )
});
static DETAIL_PROFILE_CARD_SEL: LazyLock<Selector> = LazyLock::new(|| selector(".profile_card"));
static CLIENT_PROFILE_CARD_NAME_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".profile_card h5.profile__name"));
static CLIENT_NAME_SEL: LazyLock<Selector> = LazyLock::new(|| selector("h5.profile__name"));
static CLIENT_PROFILE_CARD_ANCHOR_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".profile_card a[href*='/u/']"));
static CLIENT_CARD_BODY_ANCHOR_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".carda__body a[href*='/u/']"));
static CLIENT_PROFILE_PATH_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^/u/([^/?#]+)/?$").expect("valid mostaql client path regex"));
static CLIENT_TYPE_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".profile_card ul.meta_items li"));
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
static DETAIL_BID_ITEM_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("#bidsCollection-panel [data-bid-item]"));
/// Mostaql's public detail page caps rendered bid rows at 50; larger counts are lower bounds.
const MOSTAQL_DETAIL_BID_CAP: usize = 50;

pub struct MostaqlParser;

impl PlatformParser for MostaqlParser {
    fn platform(&self) -> Platform {
        Platform::Mostaql
    }

    fn listing_url(&self) -> &'static str {
        Platform::Mostaql.listing_url()
    }

    fn parse_rss(&self, xml: &str) -> Result<Vec<ListingStub>, String> {
        rss::parse_rss_items(Platform::Mostaql, xml, canonicalize_mostaql_rss_link)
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
        let mut metrics = ClientMetrics::default();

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

            if norm_label.contains("الميزانيه")
                || norm_label.contains("budget")
                || (norm_label.is_empty()
                    && normalize_text(&element_text(row)).contains("الميزانيه"))
            {
                apply_parsed_budget(
                    parse_budget_details(&value),
                    &mut detail.budget_min,
                    &mut detail.budget_max,
                    &mut detail.currency,
                    &mut detail.budget_raw,
                );
            } else if norm_label.contains("عدد العروض")
                || norm_label.contains("offers")
                || norm_label.contains("bids")
            {
                detail.offers_count = parse_offers_count(&value);
            } else if (norm_label.contains("تصنيف") || norm_label.contains("category"))
                && !value.is_empty()
            {
                detail.category = Some(value);
            } else if (norm_label.contains("نوع المشروع")
                || norm_label.contains("نوع العقد")
                || norm_label.contains("project type")
                || norm_label.contains("contract type"))
                && !value.is_empty()
            {
                if let Some(pt) = parse_project_type_label(&value) {
                    detail.project_type = Some(pt);
                    if pt == ProjectType::Recurring
                        && let Some(period) = parse_renewal_period(&value)
                    {
                        detail.renew_every = Some(period);
                        detail.renew_raw = Some(value);
                    }
                }
            } else if (norm_label.contains("يتجدد كل")
                || norm_label.contains("فتره التجديد")
                || norm_label.contains("التجديد")
                || norm_label.contains("renew"))
                && !value.is_empty()
            {
                detail.renew_every = parse_renewal_period(&value);
                detail.renew_raw = Some(value);
                if detail.project_type.is_none() {
                    detail.project_type = Some(ProjectType::Recurring);
                }
            } else if (norm_label.contains("مده التنفيذ") || norm_label.contains("duration"))
                && !value.is_empty()
            {
                detail.duration_days = parse_duration_days(&value);
                detail.duration_raw = Some(value);
            } else if (norm_label.contains("حاله المشروع") || norm_label == "status")
                && !value.is_empty()
            {
                detail.project_status = Some(parse_project_status(&value));
                metrics.project_status_raw = Some(value);
            } else if (norm_label.contains("صاحب المشروع") || norm_label == "client")
                && !value.is_empty()
            {
                metrics.client_name = Some(value);
            } else if (norm_label.contains("تاريخ التسجيل") || norm_label.contains("joined"))
                && !value.is_empty()
            {
                metrics.client_joined_at = parse_client_joined_date(&value);
                metrics.client_joined = Some(value);
            } else if (norm_label.contains("الدوله") || norm_label.contains("country"))
                && !value.is_empty()
            {
                metrics.client_country = Some(value);
            } else if norm_label.contains("معدل التوظيف") || norm_label.contains("hiring rate")
            {
                metrics.hiring_rate = parse_metric_percent(&value);
            } else if norm_label.contains("المشاريع المفتوحه")
                || norm_label.contains("open projects")
            {
                metrics.open_projects = parse_metric_u32(&value);
            } else if norm_label.contains("مشاريع قيد التنفيذ")
                || norm_label.contains("in progress projects")
            {
                metrics.in_progress_projects = parse_metric_u32(&value);
            } else if norm_label.contains("التواصلات الجاريه")
                || norm_label.contains("ongoing communications")
            {
                metrics.ongoing_communications = parse_metric_u32(&value);
            } else if norm_label.contains("متوسط العروض") || norm_label.contains("average bid")
            {
                let parsed = parse_budget_details(&value);
                if let Some(avg) = parsed.min.or(parsed.max) {
                    metrics.avg_offer_amount = MetricValue::Value(avg);
                }
            }
        }

        // Explicit legacy budget marker fallback inside #project-meta-panel.
        if detail.budget_min.is_none()
            && detail.budget_max.is_none()
            && detail.budget_raw.is_none()
            && let Some(el) = doc.select(&BUDGET_MARKER_SEL).next()
        {
            let budget = parse_budget_details(&element_text(el));
            detail.budget_min = budget.min;
            detail.budget_max = budget.max;
            detail.currency = budget.currency;
            detail.budget_raw = budget.raw;
        }

        // Dedicated data-type markers for Mostaql contract type & renewal cadence.
        if detail.project_type.is_none()
            && let Some(el) = doc.select(&PROJECT_TYPE_MARKER_SEL).next()
        {
            let txt = element_text(el);
            detail.project_type = parse_project_type_label(&txt);
            if detail.project_type == Some(ProjectType::Recurring)
                && detail.renew_every.is_none()
                && let Some(period) = parse_renewal_period(&txt)
            {
                detail.renew_every = Some(period);
                detail.renew_raw = Some(txt);
            }
        }
        if detail.renew_raw.is_none()
            && let Some(el) = doc.select(&RENEW_MARKER_SEL).next()
        {
            let txt = element_text(el);
            if !txt.is_empty() {
                detail.renew_every = parse_renewal_period(&txt);
                detail.renew_raw = Some(txt);
                if detail.project_type.is_none() {
                    detail.project_type = Some(ProjectType::Recurring);
                }
            }
        }

        // Status badge fallback (e.g. `<span class="label-prj-open">مفتوح</span>`).
        if detail.project_status.is_none()
            && let Some(el) = doc.select(&STATUS_BADGE_SEL).next()
        {
            let txt = element_text(el);
            if !txt.is_empty() {
                detail.project_status = Some(parse_project_status(&txt));
                if metrics.project_status_raw.is_none() {
                    metrics.project_status_raw = Some(txt);
                }
            }
        }

        // Client name, profile URL/ID, & role fallback from client-owner containers only.
        // Never fall back to page-wide `a[href*='/u/']` links, which match the logged-in
        // user's header/sidebar/tab-bar links on authenticated pages (#114).
        let has_profile_card = doc.select(&DETAIL_PROFILE_CARD_SEL).next().is_some();
        let matched_profile = if has_profile_card {
            doc.select(&CLIENT_PROFILE_CARD_ANCHOR_SEL)
                .find_map(|el| parse_client_profile_link(el).map(|link| (el, link)))
        } else {
            doc.select(&CLIENT_CARD_BODY_ANCHOR_SEL).find_map(|el| {
                if is_non_owner_container(el) {
                    return None;
                }
                parse_client_profile_link(el).map(|link| (el, link))
            })
        };
        let matched_profile_el = if let Some((el, (client_id, profile_url))) = matched_profile {
            metrics.client_id = Some(client_id);
            metrics.client_profile_url = Some(profile_url);
            Some(el)
        } else {
            None
        };
        if metrics.client_name.is_none() {
            let name_el = doc
                .select(&CLIENT_PROFILE_CARD_NAME_SEL)
                .next()
                .or_else(|| {
                    doc.select(&CLIENT_NAME_SEL)
                        .find(|el| !is_non_owner_container(*el))
                })
                .or(matched_profile_el);
            if let Some(el) = name_el {
                let txt = element_text(el);
                if !txt.is_empty() {
                    metrics.client_name = Some(txt);
                }
            }
        }
        if metrics.client_type.is_none()
            && let Some(el) = doc.select(&CLIENT_TYPE_SEL).next()
        {
            let txt = element_text(el);
            if !txt.is_empty() {
                metrics.client_type = Some(txt);
            }
        }

        detail.client_metrics_json = metrics.to_json_if_non_empty();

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
            push_unique_skill(&mut detail.skills, &mut seen_skills, element_text(el));
        }

        // Public Mostaql detail pages omit `عدد العروض` from `#project-meta-panel`, so derive
        // the exact count from rendered bid cards when fewer than the 50-card public DOM cap.
        if detail.offers_count.is_none() {
            let mut seen_bids = HashSet::new();
            for el in doc.select(&DETAIL_BID_ITEM_SEL) {
                if let Some(id) = el.value().attr("data-bid-item") {
                    let id = id.trim();
                    if !id.is_empty() {
                        seen_bids.insert(id);
                    }
                }
            }
            let bid_count = seen_bids.len();
            if bid_count >= MOSTAQL_DETAIL_BID_CAP {
                detail.offers_count = Some(MOSTAQL_DETAIL_BID_CAP as u32);
                detail.offers_count_is_lower_bound = true;
            } else if bid_count >= 1 {
                detail.offers_count = Some(bid_count as u32);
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

fn parse_client_profile_link(el: ElementRef<'_>) -> Option<(String, String)> {
    let href = el.value().attr("href")?;
    let url = resolve_platform_url_parsed(&BASE_URL, "mostaql.com", Some(href))?;
    let caps = CLIENT_PROFILE_PATH_RE.captures(url.path())?;
    let client_id = &caps[1];
    if client_id.is_empty() || client_id.contains("%2f") || client_id.contains("%2F") {
        return None;
    }
    let client_id = client_id.to_string();
    Some((client_id, url.into()))
}

fn is_non_owner_container(el: ElementRef<'_>) -> bool {
    std::iter::once(el)
        .chain(el.ancestors().filter_map(ElementRef::wrap))
        .any(|anc| {
            let v = anc.value();
            if matches!(v.name(), "header" | "nav" | "aside" | "footer" | "form") {
                return true;
            }
            if v.attr("data-bid-item").is_some() {
                return true;
            }
            if matches!(
                v.id(),
                Some(
                    "add-bid" | "bid-form_container" | "bidsCollection-panel" | "projectDetailsTab"
                )
            ) {
                return true;
            }
            v.classes().any(|cls| {
                matches!(
                    cls,
                    "hsoub-header"
                        | "hsoub-sidebar"
                        | "hsoub-tab-bar"
                        | "hsoub-dropdown"
                        | "hsoub-menu"
                        | "hsoub-sidebar-menu-item-link"
                        | "hsoub-dropdown-item-link"
                        | "hsoub-menu-item-link"
                )
            })
        })
}

fn canonicalize_mostaql_rss_link(raw_link: &str) -> Option<(String, String)> {
    let mut url = resolve_platform_url_parsed(&BASE_URL, "mostaql.com", Some(raw_link))?;
    let path = url.path();
    if path.contains("/create") {
        return None;
    }
    if let Some(caps) = RSS_GO_PATH_RE.captures(path) {
        let external_id = caps[1].to_string();
        return Some((
            external_id.clone(),
            format!("https://mostaql.com/project/{external_id}"),
        ));
    }
    let caps = RSS_PROJECT_PATH_RE.captures(path)?;
    let external_id = caps[1].to_string();
    url.set_query(None);
    url.set_fragment(None);
    Some((external_id, url.into()))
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

    let budget = row
        .select(&BUDGET_SEL)
        .next()
        .map(|el| parse_budget_details(&element_text(el)))
        .unwrap_or_default();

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
        push_unique_skill(&mut skills, &mut seen_skills, element_text(el));
    }

    let mut stub = ListingStub::new(Platform::Mostaql, external_id, title, url);
    stub.excerpt = excerpt;
    stub.budget_min = budget.min;
    stub.budget_max = budget.max;
    stub.currency = budget.currency;
    stub.budget_raw = budget.raw;
    stub.skills = skills;
    stub.offers_count = offers_count;
    stub.posted_at = posted_at;
    stub.posted_raw = posted_raw;
    Some(stub)
}

static PROFILE_CARD_SEL: LazyLock<Selector> = LazyLock::new(|| selector(".profile-card"));
static PROFILE_NAME_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".profile-card .profile-name bdi, .profile-card h1.profile-name"));
static PROFILE_TYPE_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".profile-card li.profile-type"));
static PROFILE_LOCATION_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector(".profile-card li.profile-location"));
static PROFILE_USER_STATS_SEL: LazyLock<Selector> = LazyLock::new(|| selector("#user-stats"));
static PROFILE_STATS_TR_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("#user-stats table.table-meta tr"));
static PROFILE_VERIF_SEL: LazyLock<Selector> = LazyLock::new(|| selector("#profile-stats"));
static PROFILE_VERIF_TD_SEL: LazyLock<Selector> =
    LazyLock::new(|| selector("#profile-stats table.table-meta td"));
static PROFILE_TD_SEL: LazyLock<Selector> = LazyLock::new(|| selector("td"));
static FA_CHECK_SEL: LazyLock<Selector> = LazyLock::new(|| selector("i.fa-check"));
static FA_TIMES_SEL: LazyLock<Selector> = LazyLock::new(|| selector("i.fa-times"));

pub struct MostaqlClientProfileParser;

impl ClientProfileParser for MostaqlClientProfileParser {
    fn platform(&self) -> Platform {
        Platform::Mostaql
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
        let mut metrics = init_profile_metrics(Platform::Mostaql, client_id)?;
        let doc = Html::parse_document(html);
        let has_user_stats = doc.select(&PROFILE_USER_STATS_SEL).next().is_some();
        let has_verifs = doc.select(&PROFILE_VERIF_SEL).next().is_some();
        let has_card = doc.select(&PROFILE_CARD_SEL).next().is_some();
        if !has_user_stats && !has_verifs && !has_card {
            return None;
        }
        if !has_user_stats && !has_verifs && html.contains("يجب تسجيل الدخول لتتمكن من عرض الحساب")
        {
            return None;
        }

        if let Some(el) = doc.select(&PROFILE_NAME_SEL).next() {
            let name = element_text(el);
            if !name.is_empty() {
                metrics.client_name = Some(name);
            }
        }
        if let Some(el) = doc.select(&PROFILE_TYPE_SEL).next() {
            let kind = element_text(el);
            if !kind.is_empty() {
                metrics.client_type = Some(kind);
            }
        }
        if let Some(el) = doc.select(&PROFILE_LOCATION_SEL).next() {
            let country = element_text(el);
            if !country.is_empty() {
                metrics.client_country = Some(country);
            }
        }

        for tr in doc.select(&PROFILE_STATS_TR_SEL) {
            let cells: Vec<_> = tr.select(&PROFILE_TD_SEL).take(2).collect();
            if cells.len() < 2 {
                continue;
            }
            let label = normalize_text(&element_text(cells[0]));
            let value = element_text(cells[1]);
            if value.is_empty() {
                continue;
            }
            if label.contains("معدل التوظيف") || label.contains("hiring rate") {
                metrics.hiring_rate = parse_metric_percent(&value);
            } else if label.contains("المشاريع المستلمه") || label.contains("completed projects")
            {
                metrics.completed_projects = parse_metric_u32(&value);
            } else if label.contains("المشاريع المفتوحه") || label.contains("open projects")
            {
                metrics.open_projects = parse_metric_u32(&value);
            } else if label.contains("مشاريع قيد التنفيذ") || label.contains("in progress projects")
            {
                metrics.in_progress_projects = parse_metric_u32(&value);
            } else if label.contains("التواصلات الجاريه") || label.contains("ongoing communications")
            {
                metrics.ongoing_communications = parse_metric_u32(&value);
            } else if label.contains("تاريخ التسجيل") || label.contains("joined") {
                metrics.client_joined_at = parse_joined_with_relative(&value, now);
                metrics.client_joined = Some(value);
            } else if label.contains("اخر تواجد") || label.contains("last seen") {
                metrics.last_seen_at = parse_last_seen(&value, now);
            }
        }

        for td in doc.select(&PROFILE_VERIF_TD_SEL) {
            let verified = if td.select(&FA_CHECK_SEL).next().is_some() {
                Some(true)
            } else if td.select(&FA_TIMES_SEL).next().is_some() {
                Some(false)
            } else {
                None
            };
            let Some(verified) = verified else {
                continue;
            };
            let label = normalize_text(&element_text(td));
            if label.contains("البريد") || label.contains("email") {
                metrics.email_verified = Some(verified);
            } else if label.contains("الجوال")
                || label.contains("الهاتف")
                || label.contains("phone")
            {
                metrics.phone_verified = Some(verified);
            } else if label.contains("الهويه") || label.contains("identity") {
                metrics.identity_verified = Some(verified);
            } else if label.contains("وسيله الدفع") || label.contains("payment") {
                metrics.payment_verified = Some(verified);
            }
        }

        has_extracted_profile_signals(&metrics).then_some(metrics)
    }
}

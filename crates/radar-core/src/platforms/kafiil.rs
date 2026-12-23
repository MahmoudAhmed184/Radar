use crate::model::{JobDetailData, ListingStub, Platform};
use crate::platforms::{
    PlatformParser, element_text, parse_datetime_opt, resolve_platform_url, selector,
};
use crate::text::{clean_display_text, normalize_text, parse_budget, parse_offers_count};
use regex::Regex;
use scraper::Html;
use std::collections::HashSet;
use std::sync::LazyLock;

const BASE_URL: &str = "https://kafiil.com";
static PROJECT_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/project/(\d+)").expect("valid kafiil id regex"));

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
        let card_sel = selector("#projects div.project-box, div.project-box");
        let link_sel = selector("a.name[href*='/project/'], a[href*='/project/']");
        let price_sel = selector("p.price");
        let excerpt_sel = selector("p.info-content");
        let hashtag_sel = selector("a.hashtag");
        let span_sel = selector("span.text, span");
        let clock_sel = selector("i.fa-clock");
        let offers_icon_sel = selector("i.fa-hand-holding-usd");

        let mut jobs = Vec::new();
        let mut seen = HashSet::new();

        for card in doc.select(&card_sel) {
            let Some(link) = card.select(&link_sel).next() else {
                continue;
            };
            let Some(url) = resolve_platform_url(BASE_URL, "kafiil.com", link.value().attr("href"))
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

            let (budget_min, budget_max, currency) = card
                .select(&price_sel)
                .next()
                .map(|el| parse_budget(&element_text(el)))
                .unwrap_or((None, None, None));

            let excerpt = card
                .select(&excerpt_sel)
                .next()
                .map(element_text)
                .filter(|s| !s.is_empty());

            let mut skills = Vec::new();
            let mut seen_skills = HashSet::new();
            for tag_el in card.select(&hashtag_sel) {
                let tag = element_text(tag_el);
                if !tag.is_empty() && seen_skills.insert(tag.to_lowercase()) {
                    skills.push(tag);
                }
            }

            let mut posted_raw = None;
            let mut offers_count = None;
            for span in card.select(&span_sel) {
                if posted_raw.is_none() && span.select(&clock_sel).next().is_some() {
                    let txt = element_text(span);
                    if !txt.is_empty() {
                        posted_raw = Some(txt);
                    }
                }
                if offers_count.is_none() && span.select(&offers_icon_sel).next().is_some() {
                    offers_count = parse_offers_count(&element_text(span));
                }
            }

            jobs.push(ListingStub {
                platform: Platform::Kafiil,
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
                posted_at: None,
                posted_raw,
            });
        }

        jobs
    }

    fn parse_detail(&self, html: &str) -> JobDetailData {
        let doc = Html::parse_document(html);
        let mut detail = JobDetailData::default();

        // Bound project description to the block headed by "تفاصيل المشروع"
        // so competing bids/comments never leak into the description.
        let block_sel = selector("div.block");
        let block_head_sel = selector(".block-head");
        let pad_p_sel = selector("div.has-padding p");
        let table_row_sel = selector("table.info-table tr");
        let td_sel = selector("td");
        let mut table_date: Option<String> = None;

        for block in doc.select(&block_sel) {
            let heading = block
                .select(&block_head_sel)
                .next()
                .map(|el| normalize_text(&element_text(el)))
                .unwrap_or_else(|| normalize_text(&element_text(block)));
            if detail.description.is_none() && heading.contains("تفاصيل المشروع") {
                let paras: Vec<String> = block
                    .select(&pad_p_sel)
                    .map(element_text)
                    .filter(|p| !p.is_empty())
                    .collect();
                if !paras.is_empty() {
                    detail.description = Some(paras.join("\n\n"));
                }
            }

            if heading.contains("معلومات المشروع") {
                for tr in block.select(&table_row_sel) {
                    let cells: Vec<_> = tr.select(&td_sel).take(2).collect();
                    if cells.len() < 2 {
                        continue;
                    }
                    let label = normalize_text(&element_text(cells[0]));
                    let value = element_text(cells[1]);
                    if label.contains("الميزانيه") {
                        let (min, max, cur) = parse_budget(&value);
                        if min.is_some() || max.is_some() {
                            detail.budget_min = min;
                            detail.budget_max = max;
                            detail.currency = cur;
                        }
                    } else if label.contains("عدد العروض") {
                        detail.offers_count = parse_offers_count(&value);
                    } else if label.contains("تاريخ النشر") && !value.is_empty() {
                        table_date = Some(value);
                    }
                }
            }
        }

        let cat_sel = selector("a[href*='category_id=']");
        if let Some(cat_el) = doc.select(&cat_sel).next() {
            let cat = element_text(cat_el);
            if !cat.is_empty() {
                detail.category = Some(cat);
            }
        }

        let tag_sel = selector("a.hashtag");
        let mut seen = HashSet::new();
        for el in doc.select(&tag_sel) {
            let tag = element_text(el);
            if !tag.is_empty() && seen.insert(tag.to_lowercase()) {
                detail.skills.push(tag);
            }
        }

        let span_title_sel = selector("span[title]");
        let clock_sel = selector("i.fa-clock");
        for span in doc.select(&span_title_sel) {
            if span.select(&clock_sel).next().is_some()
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

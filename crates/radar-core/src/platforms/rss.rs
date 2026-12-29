use crate::model::{ListingStub, Platform};
use crate::platforms::parse_datetime_opt;
use crate::text::clean_display_text;
use regex::Regex;
use roxmltree::{Document, Node};
use scraper::Html;
use std::collections::HashSet;
use std::sync::LazyLock;

const CONTENT_NS: &str = "http://purl.org/rss/1.0/modules/content/";
static HTML_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"</?[a-zA-Z][a-zA-Z0-9]*(?:\s[^>]*)?/?>").expect("valid tag re"));

/// Parses an RSS 2.0 XML document into deduplicated [`ListingStub`] records using `roxmltree`.
///
/// Strips leading UTF-8 BOM / whitespace before parsing so feeds with a blank line prior to
/// `<?xml ...?>` (observed on live `https://nafezly.com/feed`) parse cleanly.
/// Returns `Err` on malformed XML or non-RSS documents (missing `<rss>` root or `<channel>`).
pub(crate) fn parse_rss_items<F>(
    platform: Platform,
    xml: &str,
    canonicalize_link: F,
) -> Result<Vec<ListingStub>, String>
where
    F: Fn(&str) -> Option<(String, String)>,
{
    let trimmed = xml.trim_start_matches('\u{feff}').trim_start();
    if trimmed.is_empty() {
        return Err("empty RSS feed body".to_string());
    }

    let doc = Document::parse(trimmed).map_err(|e| format!("malformed RSS XML: {e}"))?;
    let root = doc.root_element();
    if !root.tag_name().name().eq_ignore_ascii_case("rss") {
        return Err(format!(
            "unexpected XML root element <{}> (expected <rss>)",
            root.tag_name().name()
        ));
    }

    let channel = root
        .children()
        .find(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case("channel"))
        .ok_or_else(|| "missing RSS <channel> element".to_string())?;

    let mut jobs = Vec::new();
    let mut seen = HashSet::new();

    for item in channel
        .children()
        .filter(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case("item"))
    {
        let raw_title = child_text(item, "title", None);
        let title = clean_display_text(&raw_title);
        if title.is_empty() {
            continue;
        }

        let raw_link = child_text(item, "link", None);
        let Some((external_id, url)) = canonicalize_link(raw_link.trim()) else {
            continue;
        };
        if !seen.insert(external_id.clone()) {
            continue;
        }

        let desc_raw = child_text(item, "description", None);
        let content_raw = child_text(item, "encoded", Some(CONTENT_NS));
        let chosen_desc = if content_raw.trim().len() > desc_raw.trim().len() {
            &content_raw
        } else {
            &desc_raw
        };
        let cleaned_desc = clean_rss_description(chosen_desc);
        let excerpt = (!cleaned_desc.is_empty()).then_some(cleaned_desc);

        let pub_date_raw = child_text(item, "pubDate", None);
        let pub_date_trimmed = pub_date_raw.trim();
        let posted_raw = (!pub_date_trimmed.is_empty()).then(|| pub_date_trimmed.to_string());
        let posted_at = parse_datetime_opt(posted_raw.as_deref());

        let mut stub = ListingStub::new(platform, external_id, title, url);
        stub.excerpt = excerpt;
        stub.posted_at = posted_at;
        stub.posted_raw = posted_raw;
        jobs.push(stub);
    }

    Ok(jobs)
}

fn child_text(parent: Node<'_, '_>, local_name: &str, namespace: Option<&str>) -> String {
    let Some(child) = parent.children().find(|n| {
        if !n.is_element() {
            return false;
        }
        let name_match = n.tag_name().name().eq_ignore_ascii_case(local_name);
        match namespace {
            Some(ns) => name_match && n.tag_name().namespace() == Some(ns),
            None => name_match && n.tag_name().namespace().is_none(),
        }
    }) else {
        return String::new();
    };

    let mut out = String::new();
    for node in child.descendants() {
        if node.is_text()
            && let Some(t) = node.text()
        {
            out.push_str(t);
        }
    }
    out
}

/// Cleans RSS description text while preserving paragraph/line breaks and stripping bidi marks.
/// Only invokes HTML tag stripping when markup tags are actually detected so plain text
/// comparisons like `x < 5 و y > 3` survive verbatim.
fn clean_rss_description(raw: &str) -> String {
    let stripped_storage;
    let source = if HTML_TAG_RE.is_match(raw) {
        let frag = Html::parse_fragment(raw);
        let mut buf = String::with_capacity(raw.len());
        for node in frag.tree.values() {
            if let Some(el) = node.as_element() {
                if matches!(
                    el.name(),
                    "br" | "p" | "div" | "li" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
                ) && !buf.is_empty()
                    && !buf.ends_with('\n')
                {
                    buf.push('\n');
                }
            } else if let Some(t) = node.as_text() {
                buf.push_str(t);
            }
        }
        stripped_storage = buf;
        stripped_storage.as_str()
    } else {
        raw
    };

    let mut out = String::with_capacity(source.len());
    let mut blank_run = 0usize;
    for raw_line in source.replace("\r\n", "\n").replace('\r', "\n").split('\n') {
        let line = clean_display_text(raw_line);
        if line.is_empty() {
            if !out.is_empty() {
                blank_run = blank_run.saturating_add(1);
            }
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
            if blank_run > 0 {
                out.push('\n');
            }
        }
        blank_run = 0;
        out.push_str(&line);
    }
    out
}

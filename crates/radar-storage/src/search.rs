use radar_core::Platform;
use radar_core::text::normalize_text;
use rusqlite::types::Value;

/// Normalized search query split into trigram FTS5 literal phrases (3+ Unicode scalar values)
/// and escaped `LIKE` tokens (1-2 Unicode scalar values).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedSearchQuery {
    pub normalized: String,
    pub long_tokens: Vec<String>,
    pub short_tokens: Vec<String>,
}

impl ParsedSearchQuery {
    pub fn is_empty(&self) -> bool {
        self.long_tokens.is_empty() && self.short_tokens.is_empty()
    }

    /// Returns `true` when every parsed token matches either `normalized_haystack`
    /// or a matching `platform` name (used for non-FTS5 tables such as `proposals` and `drafts`
    /// and headless preview mode without duplicating private text into `jobs_fts`).
    pub fn matches_normalized(&self, normalized_haystack: &str, platform: Platform) -> bool {
        if self.is_empty() {
            return true;
        }
        let plat = platform.as_str();
        for tok in &self.long_tokens {
            let hit_text = normalized_haystack.contains(tok.as_str());
            let hit_plat = plat == tok.as_str() || plat.starts_with(tok.as_str());
            if !hit_text && !hit_plat {
                return false;
            }
        }
        for tok in &self.short_tokens {
            if !normalized_haystack.contains(tok.as_str()) {
                return false;
            }
        }
        true
    }
}

/// Builds the single concatenated normalized search text stored in `jobs.search_text_norm`
/// (and reused for secondary tables without writing duplicate per-field normalized columns).
pub fn build_search_text_norm(title: &str, description: &str, skills: &[String]) -> String {
    let extra: usize = skills.iter().map(|s| s.len() + 1).sum();
    let mut combined = String::with_capacity(title.len() + description.len() + extra + 2);
    combined.push_str(title);
    if !description.is_empty() {
        combined.push(' ');
        combined.push_str(description);
    }
    for skill in skills {
        if !skill.is_empty() {
            combined.push(' ');
            combined.push_str(skill);
        }
    }
    normalize_text(&combined)
}

/// Normalizes a user search string and partitions unique whitespace-delimited tokens into
/// FTS5 trigram tokens (`chars().count() >= 3`) and escaped `LIKE` tokens (`1..=2` chars).
pub fn parse_search_query(raw: &str) -> ParsedSearchQuery {
    let normalized = normalize_text(raw);
    if normalized.is_empty() {
        return ParsedSearchQuery::default();
    }
    let mut long_tokens = Vec::new();
    let mut short_tokens = Vec::new();
    for tok in normalized.split_ascii_whitespace() {
        if tok.chars().count() >= 3 {
            if !long_tokens.iter().any(|existing| existing == tok) {
                long_tokens.push(tok.to_string());
            }
        } else if !short_tokens.iter().any(|existing| existing == tok) {
            short_tokens.push(tok.to_string());
        }
    }
    ParsedSearchQuery {
        normalized,
        long_tokens,
        short_tokens,
    }
}

/// Escapes a token as a strict FTS5 literal phrase by doubling embedded `"` characters
/// and wrapping the result in double quotes.
pub fn escape_fts5_literal(token: &str) -> String {
    let mut out = String::with_capacity(token.len() + 2);
    out.push('"');
    for ch in token.chars() {
        if ch == '"' {
            out.push('"');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

/// Escapes SQLite `LIKE` wildcards (`\`, `%`, `_`) using `\` as the escape character.
pub fn escape_like_literal(token: &str) -> String {
    let mut out = String::with_capacity(token.len());
    for ch in token.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Returns platforms whose canonical lowercase name equals or starts with `token`
/// (only checked for tokens with 3+ Unicode scalar values so short terms never over-match).
fn matching_platforms_for_long_token(token: &str) -> Vec<Platform> {
    Platform::ALL
        .into_iter()
        .filter(|p| {
            let name = p.as_str();
            name == token || name.starts_with(token)
        })
        .collect()
}

/// Identifies an external-content FTS5 trigram index and its backing table columns.
#[derive(Debug, Clone, Copy)]
pub struct Fts5TableSpec<'a> {
    /// Optional SQL table alias prefix including the trailing dot (e.g. `"j."` or `""`).
    pub table_prefix: &'a str,
    pub rowid_col: &'a str,
    pub norm_col: &'a str,
    pub platform_col: &'a str,
    pub fts_table: &'a str,
}

/// Appends normalized search predicates for an external-content FTS5 trigram table to `clauses`
/// and matching positional bind values to `bind_params`.
///
/// Parameterized via [`Fts5TableSpec`] so other stores can reuse the exact same SQL builder
/// if needed later.
pub fn append_fts5_search_predicates(
    spec: Fts5TableSpec<'_>,
    parsed: &ParsedSearchQuery,
    clauses: &mut Vec<String>,
    bind_params: &mut Vec<Value>,
) {
    if parsed.is_empty() {
        return;
    }

    let Fts5TableSpec {
        table_prefix,
        rowid_col,
        norm_col,
        platform_col,
        fts_table,
    } = spec;

    let mut plain_fts_terms: Vec<String> = Vec::new();
    for tok in &parsed.long_tokens {
        let plats = matching_platforms_for_long_token(tok);
        if plats.is_empty() {
            plain_fts_terms.push(escape_fts5_literal(tok));
        } else {
            let placeholders = std::iter::repeat_n("?", plats.len())
                .collect::<Vec<_>>()
                .join(", ");
            clauses.push(format!(
                "({table_prefix}{rowid_col} IN (SELECT rowid FROM {fts_table} WHERE {fts_table} MATCH ?) OR {table_prefix}{platform_col} IN ({placeholders}))"
            ));
            bind_params.push(Value::Text(escape_fts5_literal(tok)));
            for plat in plats {
                bind_params.push(Value::Text(plat.as_str().to_string()));
            }
        }
    }

    if !plain_fts_terms.is_empty() {
        clauses.push(format!(
            "{table_prefix}{rowid_col} IN (SELECT rowid FROM {fts_table} WHERE {fts_table} MATCH ?)"
        ));
        bind_params.push(Value::Text(plain_fts_terms.join(" AND ")));
    }

    for tok in &parsed.short_tokens {
        clauses.push(format!("{table_prefix}{norm_col} LIKE ? ESCAPE '\\'"));
        bind_params.push(Value::Text(format!("%{}%", escape_like_literal(tok))));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_search_query_normalizes_dedups_and_splits_by_scalar_count() {
        let q = parse_search_query("  AI   أَجمَـل  ai  c#  Rust  ");
        assert_eq!(q.short_tokens, vec!["ai", "c#"]);
        assert_eq!(q.long_tokens, vec!["اجمل", "rust"]);
    }

    #[test]
    fn escape_helpers_handle_quotes_wildcards_and_fts_operators() {
        assert_eq!(escape_fts5_literal("foo\"bar"), "\"foo\"\"bar\"");
        assert_eq!(escape_fts5_literal("c++"), "\"c++\"");
        assert_eq!(escape_fts5_literal("and"), "\"and\"");
        assert_eq!(escape_like_literal(r"50%_a\b"), r"50\%\_a\\b");
    }
}

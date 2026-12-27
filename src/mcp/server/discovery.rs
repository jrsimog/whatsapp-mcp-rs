//! Pure bilingual (EN/ES) MCP tool catalog and ranking engine for `discover_tools`.

mod catalog_admin;
mod catalog_core;
mod catalog_ext;
mod catalog_groups;
mod catalog_messaging;

use std::collections::HashSet;
use std::sync::LazyLock;

use serde::Serialize;

pub use crate::domain::text::normalize_for_search;

/// Metadata describing one WhatsApp MCP tool in the full catalog.
#[derive(Debug, Clone, Copy)]
pub struct ToolCatalogEntry {
    pub name: &'static str,
    pub toolset: &'static str,
    pub mutating: bool,
    pub summary: &'static str,
    pub keywords: &'static [&'static str],
}

/// Ranked tool discovery match returned to MCP clients.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DiscoveredTool {
    pub name: String,
    pub toolset: String,
    pub mutating: bool,
    pub enabled: bool,
    pub score: u32,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enable_hint: Option<String>,
}

/// Response returned by `discover_tools`.
#[derive(Debug, Clone, Serialize)]
pub struct DiscoverToolsResponse {
    pub query: String,
    pub total_catalog_tools: usize,
    pub active_tools_count: usize,
    pub matches: Vec<DiscoveredTool>,
}

/// Complete static catalog of all 87 MCP tools with bilingual search keywords.
pub static TOOL_CATALOG: LazyLock<Vec<ToolCatalogEntry>> = LazyLock::new(|| {
    let cap = catalog_core::CATALOG_CORE.len()
        + catalog_messaging::CATALOG_MESSAGING.len()
        + catalog_admin::CATALOG_ADMIN.len()
        + catalog_groups::CATALOG_GROUPS.len()
        + catalog_ext::CATALOG_EXT.len();
    let mut all = Vec::with_capacity(cap);
    all.extend_from_slice(catalog_core::CATALOG_CORE);
    all.extend_from_slice(catalog_messaging::CATALOG_MESSAGING);
    all.extend_from_slice(catalog_admin::CATALOG_ADMIN);
    all.extend_from_slice(catalog_groups::CATALOG_GROUPS);
    all.extend_from_slice(catalog_ext::CATALOG_EXT);
    all
});

fn tokenize(raw: &str) -> Vec<String> {
    const STOPWORDS: &[&str] = &[
        "a", "an", "and", "are", "as", "at", "be", "by", "de", "del", "do", "el", "en", "for",
        "from", "how", "i", "in", "is", "it", "la", "las", "le", "lo", "los", "me", "my", "of",
        "on", "or", "para", "por", "que", "se", "the", "to", "un", "una", "with", "con", "mi",
        "mis", "want", "quiero", "puedo", "need", "necesito", "please", "whatsapp",
    ];
    normalize_for_search(raw)
        .split_whitespace()
        .filter(|tok| tok.len() >= 2 && !STOPWORDS.contains(tok))
        .map(str::to_string)
        .collect()
}

fn score_entry(
    entry: &ToolCatalogEntry,
    raw_query: &str,
    norm_query: &str,
    tokens: &[String],
) -> u32 {
    if norm_query.trim().is_empty() {
        return 10;
    }
    let norm_name = normalize_for_search(entry.name);
    let norm_summary = normalize_for_search(entry.summary);
    let norm_keywords: Vec<String> = entry
        .keywords
        .iter()
        .map(|k| normalize_for_search(k))
        .collect();

    let mut score: u32 = 0;
    if norm_query.trim() == norm_name || raw_query.trim().eq_ignore_ascii_case(entry.name) {
        score += 200;
    } else if norm_query.contains(&norm_name) {
        score += 120;
    }

    for kw in &norm_keywords {
        if kw.contains(' ') && norm_query.contains(kw.as_str()) {
            score += 85;
        } else if !kw.is_empty() && tokens.iter().any(|t| t == kw.as_str()) {
            score += 45;
        }
    }

    let name_tokens: Vec<&str> = norm_name.split_whitespace().collect();
    let summary_tokens: Vec<&str> = norm_summary.split_whitespace().collect();
    for tok in tokens {
        if name_tokens.iter().any(|nt| nt == tok) {
            score += 38;
        } else if name_tokens
            .iter()
            .any(|nt| nt.starts_with(tok.as_str()) || (tok.len() >= 4 && tok.starts_with(nt)))
        {
            score += 20;
        }

        if norm_keywords.iter().any(|kw| {
            kw.split_whitespace()
                .any(|kwt| kwt == tok || (tok.len() >= 4 && kwt.starts_with(tok.as_str())))
        }) {
            score += 22;
        }

        if summary_tokens.iter().any(|st| st == tok) {
            score += 12;
        } else if tok.len() >= 4 && summary_tokens.iter().any(|st| st.starts_with(tok.as_str())) {
            score += 6;
        }
    }
    score
}

/// Ranks tools in [`TOOL_CATALOG`] matching `query`, preserving active/disabled visibility.
pub fn discover_matching_tools(
    query: &str,
    toolset_filter: Option<&str>,
    active_names: &HashSet<String>,
    include_disabled: bool,
    limit: usize,
) -> DiscoverToolsResponse {
    let norm_query = normalize_for_search(query);
    let query_tokens = tokenize(query);
    let ts_filter = toolset_filter
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let limit = limit.clamp(1, TOOL_CATALOG.len());

    let mut scored: Vec<(u32, usize, DiscoveredTool)> = Vec::new();
    for (idx, entry) in TOOL_CATALOG.iter().enumerate() {
        if let Some(ref ts) = ts_filter
            && entry.toolset != ts
        {
            continue;
        }
        let enabled = active_names.contains(entry.name);
        if !include_disabled && !enabled {
            continue;
        }
        let score = score_entry(entry, query, &norm_query, &query_tokens);
        if score == 0 {
            continue;
        }
        let enable_hint = (!enabled).then(|| {
            format!(
                "Restart MCP server with `--toolsets default,{}` or `--toolsets all` to enable `{}`.",
                entry.toolset, entry.name
            )
        });
        scored.push((
            score,
            idx,
            DiscoveredTool {
                name: entry.name.to_string(),
                toolset: entry.toolset.to_string(),
                mutating: entry.mutating,
                enabled,
                score,
                summary: entry.summary.to_string(),
                enable_hint,
            },
        ));
    }

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let matches = scored
        .into_iter()
        .take(limit)
        .map(|(_, _, item)| item)
        .collect();

    DiscoverToolsResponse {
        query: query.to_string(),
        total_catalog_tools: TOOL_CATALOG.len(),
        active_tools_count: active_names.len(),
        matches,
    }
}

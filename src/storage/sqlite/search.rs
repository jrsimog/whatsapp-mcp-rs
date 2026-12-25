//! Multi-harness SQLite FTS5 query compiler, accent-insensitive chat/sender name resolvers,
//! attachment media-type SQL predicates, and match-centered token-saving snippet extraction.

use std::collections::HashSet;

use rusqlite::{Connection, types::Value};

use super::types::{expand_allowed_jids, expand_single_jid};
use crate::error::AppResult;
use crate::mcp::server::discovery::normalize_for_search;

const MIN_AUTO_PREFIX_CHARS: usize = 3;
const MIN_SNIPPET_CHARS: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq)]
enum FtsLexeme {
    Term(String),
    Or,
    Not,
}

/// Resolved sender filter supporting direct JIDs, phone prefixes, or human display names.
#[derive(Debug, Clone)]
pub(super) enum ResolvedSenderFilter {
    /// Exact JID set (expanded across `LID <-> PN` mappings).
    Jids(Vec<String>),
    /// Numeric phone prefix matched against `m.sender` and `lid_mappings`.
    PhonePrefix(String),
    /// Name filter matched zero visible contacts.
    Empty,
}

/// Returns `true` when `raw` looks like a WhatsApp JID (`...@...`) or a numeric phone number
/// rather than a human contact or group display name.
pub fn looks_like_jid_or_phone(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.contains('@') {
        return true;
    }
    let has_alpha = trimmed.chars().any(char::is_alphabetic);
    let digit_count = trimmed.chars().filter(char::is_ascii_digit).count();
    !has_alpha && digit_count >= 5
}

/// Compiles arbitrary natural-language or LLM-authored search strings into a fault-tolerant
/// SQLite FTS5 `MATCH` expression supporting automatic prefix matching (`>= 3` chars), quoted
/// exact phrases (`"..."`), boolean `OR` / `|`, and `NOT` / `-exclude` terms.
///
/// Returns `None` when the input contains no positive alphanumeric search terms (for example,
/// pure emoji queries), signaling the caller to fall back to `LIKE`.
pub fn build_fts_query(raw: &str) -> Option<String> {
    let raw_lexemes = lex_search_input(raw);
    if raw_lexemes.is_empty() {
        return None;
    }

    let mut out: Vec<String> = Vec::new();
    let mut pending_op: Option<FtsLexeme> = None;
    let mut has_positive_term = false;

    for lex in raw_lexemes {
        match lex {
            FtsLexeme::Or => {
                if has_positive_term && pending_op.is_none() {
                    pending_op = Some(FtsLexeme::Or);
                }
            }
            FtsLexeme::Not => {
                if has_positive_term {
                    pending_op = Some(FtsLexeme::Not);
                }
            }
            FtsLexeme::Term(expr) => {
                if !has_positive_term {
                    out.push(expr);
                    has_positive_term = true;
                    pending_op = None;
                } else {
                    match pending_op.take() {
                        Some(FtsLexeme::Or) => {
                            out.push("OR".to_string());
                            out.push(expr);
                        }
                        Some(FtsLexeme::Not) => {
                            out.push("NOT".to_string());
                            out.push(expr);
                        }
                        _ => {
                            out.push("AND".to_string());
                            out.push(expr);
                        }
                    }
                }
            }
        }
    }

    if has_positive_term {
        Some(out.join(" "))
    } else {
        None
    }
}

fn lex_search_input(raw: &str) -> Vec<FtsLexeme> {
    let mut lexemes = Vec::new();
    let mut chars = raw.chars().peekable();

    while let Some(&ch) = chars.peek() {
        if ch.is_whitespace() {
            let _ = chars.next();
            continue;
        }
        if ch == '"' {
            let _ = chars.next();
            let mut phrase_buf = String::new();
            let mut closed = false;
            for next_ch in chars.by_ref() {
                if next_ch == '"' {
                    closed = true;
                    break;
                }
                phrase_buf.push(next_ch);
            }
            if closed {
                let words = extract_alnum_words(&phrase_buf);
                if !words.is_empty() {
                    let joined = words.join(" ");
                    lexemes.push(FtsLexeme::Term(format!("\"{joined}\"")));
                }
            } else {
                append_unquoted_segment(&phrase_buf, &mut lexemes);
            }
            continue;
        }

        let mut token = String::new();
        while let Some(&c) = chars.peek() {
            if c.is_whitespace() || c == '"' {
                break;
            }
            token.push(c);
            let _ = chars.next();
        }
        append_unquoted_segment(&token, &mut lexemes);
    }

    lexemes
}

fn append_unquoted_segment(token: &str, lexemes: &mut Vec<FtsLexeme>) {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return;
    }
    if trimmed == "OR" || trimmed == "|" {
        lexemes.push(FtsLexeme::Or);
        return;
    }
    if trimmed == "AND" || trimmed == "&" {
        return;
    }
    if trimmed == "NOT" {
        lexemes.push(FtsLexeme::Not);
        return;
    }

    if let Some(excluded) = trimmed.strip_prefix('-')
        && excluded.chars().next().is_some_and(char::is_alphabetic)
    {
        let explicit_star = excluded.ends_with('*');
        let words = extract_alnum_words(excluded);
        if !words.is_empty() {
            lexemes.push(FtsLexeme::Not);
            for w in words {
                lexemes.push(FtsLexeme::Term(format_fts_word(&w, explicit_star)));
            }
            return;
        }
    }

    let explicit_star = trimmed.ends_with('*');
    let words = extract_alnum_words(trimmed);
    let last_idx = words.len().saturating_sub(1);
    for (idx, w) in words.into_iter().enumerate() {
        let star = if idx == last_idx {
            explicit_star
        } else {
            false
        };
        lexemes.push(FtsLexeme::Term(format_fts_word(&w, star)));
    }
}

fn extract_alnum_words(input: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    for ch in input.chars() {
        if ch.is_alphanumeric() {
            current.push(ch);
        } else if !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

fn format_fts_word(word: &str, explicit_star: bool) -> String {
    let char_count = word.chars().count();
    if explicit_star || char_count >= MIN_AUTO_PREFIX_CHARS {
        format!("\"{word}\"*")
    } else {
        format!("\"{word}\"")
    }
}

/// Resolves a `chat_jid` filter that may be a JID, a phone number, or a human contact/group name.
///
/// Returns `(expanded_jids, matched_by_name)`. Locked chats are excluded prior to and after
/// `LID <-> PN` expansion whenever `include_locked` is `false` to preserve zero-oracle privacy.
pub(super) fn resolve_chat_filter_jids(
    conn: &Connection,
    raw_filter: &str,
    include_locked: bool,
    locked_jids: &HashSet<String>,
) -> AppResult<(Vec<String>, bool)> {
    let trimmed = raw_filter.trim();
    if looks_like_jid_or_phone(trimmed) {
        let mut variants = expand_single_jid(conn, trimmed)?;
        if !include_locked {
            variants.retain(|j| !locked_jids.contains(j));
        }
        return Ok((variants, false));
    }

    let matched = match_visible_jids_by_name(conn, trimmed, include_locked, locked_jids, true)?;
    Ok((matched, true))
}

/// Resolves a `sender_phone_number` filter that may be a phone number, JID, or contact name.
pub(super) fn resolve_sender_filter(
    conn: &Connection,
    raw_filter: &str,
    include_locked: bool,
    locked_jids: &HashSet<String>,
) -> AppResult<ResolvedSenderFilter> {
    let trimmed = raw_filter.trim();
    if trimmed.contains('@') {
        let mut variants = expand_single_jid(conn, trimmed)?;
        if !include_locked {
            variants.retain(|j| !locked_jids.contains(j));
        }
        return if variants.is_empty() {
            Ok(ResolvedSenderFilter::Empty)
        } else {
            Ok(ResolvedSenderFilter::Jids(variants))
        };
    }

    if looks_like_jid_or_phone(trimmed) {
        let digits: String = trimmed.chars().filter(char::is_ascii_digit).collect();
        return if digits.is_empty() {
            Ok(ResolvedSenderFilter::Empty)
        } else {
            Ok(ResolvedSenderFilter::PhonePrefix(digits))
        };
    }

    let matched = match_visible_jids_by_name(conn, trimmed, include_locked, locked_jids, false)?;
    if matched.is_empty() {
        Ok(ResolvedSenderFilter::Empty)
    } else {
        Ok(ResolvedSenderFilter::Jids(matched))
    }
}

fn match_visible_jids_by_name(
    conn: &Connection,
    name_query: &str,
    include_locked: bool,
    locked_jids: &HashSet<String>,
    include_group_chats: bool,
) -> AppResult<Vec<String>> {
    let norm_q = normalize_for_search(name_query);
    let tokens: Vec<&str> = norm_q.split_whitespace().collect();
    if tokens.is_empty() {
        return Ok(Vec::new());
    }

    let mut seeds: HashSet<String> = HashSet::new();

    {
        let mut stmt = conn.prepare_cached(
            "SELECT jid, COALESCE(full_name, ''), COALESCE(push_name, '') FROM contacts",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (jid, full, push) = row?;
            if !include_locked && locked_jids.contains(&jid) {
                continue;
            }
            let hay = normalize_for_search(&format!("{full} {push}"));
            if tokens.iter().all(|tok| hay.contains(tok)) {
                seeds.insert(jid);
            }
        }
    }

    {
        let chat_sql = if include_group_chats {
            "SELECT jid, COALESCE(name, '') FROM chats WHERE NULLIF(name, '') IS NOT NULL"
        } else {
            "SELECT jid, COALESCE(name, '') FROM chats WHERE is_group = 0 AND NULLIF(name, '') IS NOT NULL"
        };
        let mut stmt = conn.prepare(chat_sql)?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for row in rows {
            let (jid, name) = row?;
            if !include_locked && locked_jids.contains(&jid) {
                continue;
            }
            let hay = normalize_for_search(&name);
            if tokens.iter().all(|tok| hay.contains(tok)) {
                seeds.insert(jid);
            }
        }
    }

    if seeds.is_empty() {
        return Ok(Vec::new());
    }

    let mut expanded = expand_allowed_jids(conn, &seeds)?;
    if !include_locked {
        expanded.retain(|j| !locked_jids.contains(j));
    }
    Ok(expanded)
}

/// Appends a SQL `WHERE` predicate and bind parameters for `MessageQuery.media_type`.
pub(super) fn append_media_type_filter(
    raw_media_type: &str,
    wheres: &mut Vec<String>,
    params_vec: &mut Vec<Value>,
) {
    let kind = raw_media_type.trim().to_ascii_lowercase();
    if kind.is_empty() {
        return;
    }
    match kind.as_str() {
        "any" | "media" | "*" | "attachment" | "attachments" => {
            wheres.push("(m.media_type IS NOT NULL AND m.media_type <> '')".to_string());
        }
        "none" | "text" | "plain" => {
            wheres.push("(m.media_type IS NULL OR m.media_type = '')".to_string());
        }
        "image" | "images" | "photo" | "photos" => {
            wheres.push("LOWER(COALESCE(m.media_type, '')) = 'image'".to_string());
        }
        "video" | "videos" => {
            wheres.push("LOWER(COALESCE(m.media_type, '')) = 'video'".to_string());
        }
        "audio" | "voice" | "ptt" => {
            wheres.push("LOWER(COALESCE(m.media_type, '')) = 'audio'".to_string());
        }
        "sticker" | "stickers" => {
            wheres.push("LOWER(COALESCE(m.media_type, '')) = 'sticker'".to_string());
        }
        "audio_sticker" | "audiosticker" => {
            wheres.push(
                "(LOWER(COALESCE(m.media_type, '')) = 'sticker' AND m.sticker_audio_json IS NOT NULL AND m.sticker_audio_json <> '')"
                    .to_string(),
            );
        }
        "document" | "documents" | "file" | "files" => {
            wheres.push("LOWER(COALESCE(m.media_type, '')) = 'document'".to_string());
        }
        "pdf" => {
            wheres.push(
                "(LOWER(COALESCE(m.mime_type, '')) LIKE '%pdf%' OR LOWER(COALESCE(m.filename, '')) LIKE '%.pdf')"
                    .to_string(),
            );
        }
        "md" | "markdown" => {
            wheres.push(
                "(LOWER(COALESCE(m.mime_type, '')) LIKE '%markdown%' OR LOWER(COALESCE(m.filename, '')) LIKE '%.md' OR LOWER(COALESCE(m.filename, '')) LIKE '%.markdown')"
                    .to_string(),
            );
        }
        "word" | "doc" | "docx" | "odt" | "rtf" => {
            wheres.push(
                "(LOWER(COALESCE(m.mime_type, '')) LIKE '%word%' OR LOWER(COALESCE(m.mime_type, '')) LIKE '%opendocument.text%' OR LOWER(COALESCE(m.filename, '')) LIKE '%.docx' OR LOWER(COALESCE(m.filename, '')) LIKE '%.doc' OR LOWER(COALESCE(m.filename, '')) LIKE '%.odt' OR LOWER(COALESCE(m.filename, '')) LIKE '%.rtf')"
                    .to_string(),
            );
        }
        "excel" | "spreadsheet" | "xls" | "xlsx" | "ods" | "csv" => {
            wheres.push(
                "(LOWER(COALESCE(m.mime_type, '')) LIKE '%spreadsheet%' OR LOWER(COALESCE(m.mime_type, '')) LIKE '%ms-excel%' OR LOWER(COALESCE(m.mime_type, '')) LIKE '%csv%' OR LOWER(COALESCE(m.filename, '')) LIKE '%.xlsx' OR LOWER(COALESCE(m.filename, '')) LIKE '%.xls' OR LOWER(COALESCE(m.filename, '')) LIKE '%.ods' OR LOWER(COALESCE(m.filename, '')) LIKE '%.csv')"
                    .to_string(),
            );
        }
        "presentation" | "ppt" | "pptx" | "odp" => {
            wheres.push(
                "(LOWER(COALESCE(m.mime_type, '')) LIKE '%presentation%' OR LOWER(COALESCE(m.mime_type, '')) LIKE '%powerpoint%' OR LOWER(COALESCE(m.filename, '')) LIKE '%.pptx' OR LOWER(COALESCE(m.filename, '')) LIKE '%.ppt' OR LOWER(COALESCE(m.filename, '')) LIKE '%.odp')"
                    .to_string(),
            );
        }
        "epub" | "ebook" => {
            wheres.push(
                "(LOWER(COALESCE(m.mime_type, '')) LIKE '%epub%' OR LOWER(COALESCE(m.filename, '')) LIKE '%.epub')"
                    .to_string(),
            );
        }
        "pub" | "publisher" => {
            wheres.push(
                "(LOWER(COALESCE(m.mime_type, '')) LIKE '%publisher%' OR LOWER(COALESCE(m.filename, '')) LIKE '%.pub')"
                    .to_string(),
            );
        }
        other => {
            let clean_ext = other.trim_start_matches('.');
            wheres.push(
                "(LOWER(COALESCE(m.media_type, '')) = ? OR LOWER(COALESCE(m.mime_type, '')) LIKE ? OR LOWER(COALESCE(m.filename, '')) LIKE ?)"
                    .to_string(),
            );
            params_vec.push(Value::Text(clean_ext.to_string()));
            params_vec.push(Value::Text(format!("%{clean_ext}%")));
            params_vec.push(Value::Text(format!("%.{}", clean_ext)));
        }
    }
}

/// Extracts a match-centered character snippet of at most `max_chars` (floored at 40 chars)
/// from `content`, preserving surrounding context around the first matched query term.
pub fn truncate_content_around_query(
    content: &str,
    raw_query: Option<&str>,
    max_chars: usize,
) -> String {
    let cap = max_chars.max(MIN_SNIPPET_CHARS);
    let chars: Vec<char> = content.chars().collect();
    if chars.len() <= cap {
        return content.to_string();
    }

    let match_char_idx = raw_query
        .and_then(|q| find_first_query_term_char_offset(&chars, q))
        .unwrap_or(0);

    let half = cap / 2;
    let mut start = match_char_idx.saturating_sub(half);
    if start + cap > chars.len() {
        start = chars.len() - cap;
    }
    let end = start + cap;
    let omitted = chars.len() - cap;

    let window: String = chars[start..end].iter().collect();
    match (start > 0, end < chars.len()) {
        (true, true) => format!("…{window}… [+{omitted} chars]"),
        (true, false) => format!("…{window} [+{omitted} chars]"),
        (false, true) => format!("{window}… [+{omitted} chars]"),
        (false, false) => window,
    }
}

fn find_first_query_term_char_offset(chars: &[char], raw_query: &str) -> Option<usize> {
    let terms: Vec<String> = extract_alnum_words(raw_query)
        .into_iter()
        .filter(|w| !matches!(w.as_str(), "OR" | "AND" | "NOT"))
        .map(|w| fold_ascii_diacritics_str(&w))
        .filter(|w| !w.is_empty())
        .collect();
    if terms.is_empty() {
        return None;
    }

    let folded_hay: Vec<char> = chars.iter().copied().map(fold_single_char).collect();
    let mut best: Option<usize> = None;

    for term in &terms {
        let needle: Vec<char> = term.chars().collect();
        if needle.is_empty() || needle.len() > folded_hay.len() {
            continue;
        }
        if let Some(pos) = folded_hay.windows(needle.len()).position(|w| w == needle) {
            best = Some(best.map_or(pos, |b| b.min(pos)));
        }
    }
    best
}

fn fold_ascii_diacritics_str(s: &str) -> String {
    s.chars().map(fold_single_char).collect()
}

fn fold_single_char(c: char) -> char {
    let lower = c.to_lowercase().next().unwrap_or(c);
    match lower {
        'á' | 'à' | 'ä' | 'â' | 'ã' | 'å' => 'a',
        'é' | 'è' | 'ë' | 'ê' => 'e',
        'í' | 'ì' | 'ï' | 'î' => 'i',
        'ó' | 'ò' | 'ö' | 'ô' | 'õ' => 'o',
        'ú' | 'ù' | 'ü' | 'û' => 'u',
        'ñ' => 'n',
        'ç' => 'c',
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fts_compiler_handles_prefixes_phrases_booleans_punctuation_and_unclosed_quotes() {
        assert_eq!(
            build_fts_query("recet medica").as_deref(),
            Some("\"recet\"* AND \"medica\"*")
        );
        assert_eq!(
            build_fts_query("factura OR boleta").as_deref(),
            Some("\"factura\"* OR \"boleta\"*")
        );
        assert_eq!(
            build_fts_query("\"informe final\" 2026 -borrador").as_deref(),
            Some("\"informe final\" AND \"2026\"* NOT \"borrador\"*")
        );
        assert_eq!(
            build_fts_query("si ia*").as_deref(),
            Some("\"si\" AND \"ia\"*")
        );
        assert_eq!(
            build_fts_query("Contrato_Arriendo-2026.pdf").as_deref(),
            Some("\"Contrato\"* AND \"Arriendo\"* AND \"2026\"* AND \"pdf\"*")
        );
        assert_eq!(
            build_fts_query("OR AND NOT \"frase sin cerrar C++").as_deref(),
            Some("\"frase\"* AND \"sin\"* AND \"cerrar\"* AND \"C\"")
        );
        assert_eq!(build_fts_query("👍 🔒 ..."), None);
    }

    #[test]
    fn snippet_truncation_centers_around_matched_accented_term() {
        let long = format!(
            "{}La facturación electrónica quedó aprobada ayer.{}",
            "x".repeat(300),
            "y".repeat(300)
        );
        let snip = truncate_content_around_query(&long, Some("facturacion"), 80);
        assert!(snip.contains("facturación electrónica"));
        assert!(snip.starts_with('…'));
        assert!(snip.contains("[+"));
    }
}

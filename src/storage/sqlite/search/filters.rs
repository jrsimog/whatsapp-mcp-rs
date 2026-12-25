//! Accent-insensitive chat/sender filter resolution and attachment media-type SQL predicates.

use std::collections::HashSet;

use rusqlite::{Connection, types::Value};

use super::fts::escape_like_pattern;
use crate::domain::text::normalize_for_search;
use crate::error::AppResult;
use crate::storage::sqlite::types::{expand_allowed_jids, expand_single_jid};

const SELECT_CONTACTS_NAMES_SQL: &str =
    "SELECT jid, COALESCE(full_name, ''), COALESCE(push_name, '') FROM contacts";
const SELECT_ALL_CHAT_NAMES_SQL: &str =
    "SELECT jid, COALESCE(name, '') FROM chats WHERE NULLIF(name, '') IS NOT NULL";
const SELECT_DIRECT_CHAT_NAMES_SQL: &str =
    "SELECT jid, COALESCE(name, '') FROM chats WHERE is_group = 0 AND NULLIF(name, '') IS NOT NULL";

const MEDIA_TYPE_PREDICATES: &[(&[&str], &str)] = &[
    (
        &["any", "media", "*", "attachment", "attachments"],
        "(m.media_type IS NOT NULL AND m.media_type <> '')",
    ),
    (
        &["none", "text", "plain"],
        "(m.media_type IS NULL OR m.media_type = '')",
    ),
    (
        &["image", "images", "photo", "photos"],
        "LOWER(COALESCE(m.media_type, '')) = 'image'",
    ),
    (
        &["video", "videos"],
        "LOWER(COALESCE(m.media_type, '')) = 'video'",
    ),
    (
        &["audio", "voice", "ptt"],
        "LOWER(COALESCE(m.media_type, '')) = 'audio'",
    ),
    (
        &["sticker", "stickers"],
        "LOWER(COALESCE(m.media_type, '')) = 'sticker'",
    ),
    (
        &["audio_sticker", "audiosticker"],
        "(LOWER(COALESCE(m.media_type, '')) = 'sticker' AND m.sticker_audio_json IS NOT NULL AND m.sticker_audio_json <> '')",
    ),
    (
        &["document", "documents", "file", "files"],
        "LOWER(COALESCE(m.media_type, '')) = 'document'",
    ),
    (
        &["pdf"],
        "(LOWER(COALESCE(m.mime_type, '')) LIKE '%pdf%' OR LOWER(COALESCE(m.filename, '')) LIKE '%.pdf')",
    ),
    (
        &["md", "markdown"],
        "(LOWER(COALESCE(m.mime_type, '')) LIKE '%markdown%' OR LOWER(COALESCE(m.filename, '')) LIKE '%.md' OR LOWER(COALESCE(m.filename, '')) LIKE '%.markdown')",
    ),
    (
        &["word", "doc", "docx", "odt", "rtf"],
        "(LOWER(COALESCE(m.mime_type, '')) LIKE '%word%' OR LOWER(COALESCE(m.mime_type, '')) LIKE '%opendocument.text%' OR LOWER(COALESCE(m.filename, '')) LIKE '%.docx' OR LOWER(COALESCE(m.filename, '')) LIKE '%.doc' OR LOWER(COALESCE(m.filename, '')) LIKE '%.odt' OR LOWER(COALESCE(m.filename, '')) LIKE '%.rtf')",
    ),
    (
        &["excel", "spreadsheet", "xls", "xlsx", "ods", "csv"],
        "(LOWER(COALESCE(m.mime_type, '')) LIKE '%spreadsheet%' OR LOWER(COALESCE(m.mime_type, '')) LIKE '%ms-excel%' OR LOWER(COALESCE(m.mime_type, '')) LIKE '%csv%' OR LOWER(COALESCE(m.filename, '')) LIKE '%.xlsx' OR LOWER(COALESCE(m.filename, '')) LIKE '%.xls' OR LOWER(COALESCE(m.filename, '')) LIKE '%.ods' OR LOWER(COALESCE(m.filename, '')) LIKE '%.csv')",
    ),
    (
        &["presentation", "ppt", "pptx", "odp"],
        "(LOWER(COALESCE(m.mime_type, '')) LIKE '%presentation%' OR LOWER(COALESCE(m.mime_type, '')) LIKE '%powerpoint%' OR LOWER(COALESCE(m.filename, '')) LIKE '%.pptx' OR LOWER(COALESCE(m.filename, '')) LIKE '%.ppt' OR LOWER(COALESCE(m.filename, '')) LIKE '%.odp')",
    ),
    (
        &["epub", "ebook"],
        "(LOWER(COALESCE(m.mime_type, '')) LIKE '%epub%' OR LOWER(COALESCE(m.filename, '')) LIKE '%.epub')",
    ),
    (
        &["pub", "publisher"],
        "(LOWER(COALESCE(m.mime_type, '')) LIKE '%publisher%' OR LOWER(COALESCE(m.filename, '')) LIKE '%.pub')",
    ),
];

/// Resolved sender filter supporting direct JIDs, phone prefixes, or human display names.
#[derive(Debug, Clone)]
pub(in crate::storage::sqlite) enum ResolvedSenderFilter {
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

/// Resolves a `chat_jid` filter that may be a JID, a phone number, or a human contact/group name.
///
/// Returns `(expanded_jids, matched_by_name)`. Locked chats are excluded prior to and after
/// `LID <-> PN` expansion whenever `include_locked` is `false` to preserve zero-oracle privacy.
pub(in crate::storage::sqlite) fn resolve_chat_filter_jids(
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
pub(in crate::storage::sqlite) fn resolve_sender_filter(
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

/// Appends a SQL `WHERE` predicate and bind parameters for `MessageQuery.media_type`.
pub(in crate::storage::sqlite) fn append_media_type_filter(
    raw_media_type: &str,
    wheres: &mut Vec<String>,
    params_vec: &mut Vec<Value>,
) {
    let kind = raw_media_type.trim().to_ascii_lowercase();
    if kind.is_empty() {
        return;
    }
    if let Some((_, predicate)) = MEDIA_TYPE_PREDICATES
        .iter()
        .find(|(aliases, _)| aliases.contains(&kind.as_str()))
    {
        wheres.push((*predicate).to_string());
        return;
    }

    let clean_ext = kind.trim_start_matches('.');
    let escaped = escape_like_pattern(clean_ext);
    wheres.push(
        "(LOWER(COALESCE(m.media_type, '')) = ? OR LOWER(COALESCE(m.mime_type, '')) LIKE ? ESCAPE '\\' OR LOWER(COALESCE(m.filename, '')) LIKE ? ESCAPE '\\')"
            .to_string(),
    );
    params_vec.push(Value::Text(clean_ext.to_string()));
    params_vec.push(Value::Text(format!("%{escaped}%")));
    params_vec.push(Value::Text(format!("%.{}", escaped)));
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

    let mut seeds = HashSet::new();
    collect_matching_contact_jids(conn, &tokens, include_locked, locked_jids, &mut seeds)?;
    collect_matching_chat_jids(
        conn,
        &tokens,
        include_locked,
        locked_jids,
        include_group_chats,
        &mut seeds,
    )?;

    if seeds.is_empty() {
        return Ok(Vec::new());
    }

    let mut expanded = expand_allowed_jids(conn, &seeds)?;
    if !include_locked {
        expanded.retain(|j| !locked_jids.contains(j));
    }
    Ok(expanded)
}

fn collect_matching_contact_jids(
    conn: &Connection,
    tokens: &[&str],
    include_locked: bool,
    locked_jids: &HashSet<String>,
    seeds: &mut HashSet<String>,
) -> AppResult<()> {
    let mut stmt = conn.prepare_cached(SELECT_CONTACTS_NAMES_SQL)?;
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
    Ok(())
}

fn collect_matching_chat_jids(
    conn: &Connection,
    tokens: &[&str],
    include_locked: bool,
    locked_jids: &HashSet<String>,
    include_group_chats: bool,
    seeds: &mut HashSet<String>,
) -> AppResult<()> {
    let chat_sql = if include_group_chats {
        SELECT_ALL_CHAT_NAMES_SQL
    } else {
        SELECT_DIRECT_CHAT_NAMES_SQL
    };
    let mut stmt = conn.prepare_cached(chat_sql)?;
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
    Ok(())
}

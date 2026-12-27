//! Two-phase FTS5 + BM25 message listing with modular filter planning and cached hydration.

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, params_from_iter, types::Value};

use crate::domain::models::{MessageQuery, MessageRecord, MessageSortBy};
use crate::domain::text::truncate_content_around_query;
use crate::error::{AppError, AppResult};
use crate::storage::sqlite::SqliteMessageStore;
use crate::storage::sqlite::search::{
    ResolvedSenderFilter, append_like_fallback_filter, append_media_type_filter, build_fts_query,
    resolve_chat_filter_jids, resolve_sender_filter,
};
use crate::storage::sqlite::types::{
    attach_reactions, base_message_select, collect_locked_chat_jids, encode_json_param,
    expand_allowed_jids, map_message_row,
};

const HYDRATE_MESSAGES_SQL: &str = concat!(
    base_message_select!(),
    " WHERE m.rowid IN (SELECT value FROM json_each(?1)) ORDER BY m.timestamp DESC"
);

struct MessageListPlan {
    id_sql: String,
    params: Vec<Value>,
    preserve_order: bool,
}

impl SqliteMessageStore {
    /// Queries and ranks stored messages using multi-column FTS5 (`content` + `filename`),
    /// optional BM25 relevance scoring, one-call contact/group name resolution, media-type
    /// filters, two-phase deferred hydration, and match-centered snippet truncation.
    pub fn list_messages(&self, query: &MessageQuery) -> AppResult<Vec<MessageRecord>> {
        let conn = self.read_conn()?;
        let Some(plan) = build_message_list_plan(&conn, query)? else {
            return Ok(Vec::new());
        };

        let winners = fetch_winner_rowids(&conn, &plan.id_sql, plan.params)?;
        if winners.is_empty() {
            return Ok(Vec::new());
        }

        let mut records = hydrate_message_winners(&conn, winners, plan.preserve_order)?;
        attach_reactions(&conn, &mut records)?;

        if let Some(max_chars) = query.max_content_chars {
            for rec in &mut records {
                rec.content =
                    truncate_content_around_query(&rec.content, query.query.as_deref(), max_chars);
            }
        }
        Ok(records)
    }
}

fn build_message_list_plan(
    conn: &Connection,
    query: &MessageQuery,
) -> AppResult<Option<MessageListPlan>> {
    let limit = query.limit.clamp(1, 200) as i64;
    let offset = (query.page.saturating_mul(limit as usize)) as i64;

    let mut id_sql = String::from("SELECT m.rowid, m.id, m.chat_jid FROM messages m\n");
    let mut wheres = Vec::new();
    let mut params_vec: Vec<Value> = Vec::new();

    let (locked_set, expanded_allowed) =
        match append_scope_filters(conn, query, &mut wheres, &mut params_vec)? {
            Some(scopes) => scopes,
            None => return Ok(None),
        };

    let has_fts_join =
        append_text_and_time_filters(query, &mut id_sql, &mut wheres, &mut params_vec);

    if !append_chat_filter(
        conn,
        query,
        expanded_allowed.as_ref(),
        &locked_set,
        &mut wheres,
        &mut params_vec,
    )? {
        return Ok(None);
    }

    if !append_sender_filter(
        conn,
        query,
        &locked_set,
        &mut id_sql,
        &mut wheres,
        &mut params_vec,
    )? {
        return Ok(None);
    }

    if !wheres.is_empty() {
        id_sql.push_str("WHERE ");
        id_sql.push_str(&wheres.join(" AND "));
        id_sql.push('\n');
    }

    let want_relevance = has_fts_join && query.sort_by == MessageSortBy::Relevance;
    let restricted_scope = !query.include_locked || expanded_allowed.is_some();
    let preserve_order = if want_relevance && !restricted_scope {
        id_sql.push_str(
            "ORDER BY bm25(messages_fts, 1.0, 2.0) ASC, m.timestamp DESC\nLIMIT ? OFFSET ?",
        );
        true
    } else if want_relevance {
        append_visible_only_relevance_order(query.query.as_deref(), &mut id_sql, &mut params_vec)
    } else {
        id_sql.push_str("ORDER BY m.timestamp DESC\nLIMIT ? OFFSET ?");
        false
    };
    params_vec.push(Value::Integer(limit));
    params_vec.push(Value::Integer(offset));

    Ok(Some(MessageListPlan {
        id_sql,
        params: params_vec,
        preserve_order,
    }))
}

fn append_visible_only_relevance_order(
    raw_query: Option<&str>,
    id_sql: &mut String,
    params_vec: &mut Vec<Value>,
) -> bool {
    let terms: Vec<String> = raw_query
        .unwrap_or("")
        .split_whitespace()
        .filter(|t| !t.starts_with('-') && !matches!(*t, "OR" | "AND" | "NOT"))
        .map(|t| {
            t.trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
        })
        .filter(|t| !t.is_empty())
        .take(8)
        .collect();
    if terms.is_empty() {
        id_sql.push_str("ORDER BY m.timestamp DESC\nLIMIT ? OFFSET ?");
        return false;
    }
    let exprs: Vec<&str> = terms
        .iter()
        .map(|_| {
            "(CASE WHEN instr(lower(COALESCE(m.filename, '')), ?) > 0 THEN 2 ELSE 0 END \
             + CASE WHEN instr(lower(COALESCE(m.content, '')), ?) > 0 THEN 1 ELSE 0 END)"
        })
        .collect();
    for term in terms {
        params_vec.push(Value::Text(term.clone()));
        params_vec.push(Value::Text(term));
    }
    id_sql.push_str("ORDER BY (");
    id_sql.push_str(&exprs.join(" + "));
    id_sql.push_str(") DESC, m.timestamp DESC\nLIMIT ? OFFSET ?");
    true
}

type ScopeFilters = (HashSet<String>, Option<HashSet<String>>);

fn append_scope_filters(
    conn: &Connection,
    query: &MessageQuery,
    wheres: &mut Vec<String>,
    params_vec: &mut Vec<Value>,
) -> AppResult<Option<ScopeFilters>> {
    let locked_vec = if query.include_locked {
        Vec::new()
    } else {
        collect_locked_chat_jids(conn)?
    };
    let locked_set: HashSet<String> = locked_vec.iter().cloned().collect();

    if !locked_vec.is_empty() {
        wheres.push("m.chat_jid NOT IN (SELECT value FROM json_each(?))".to_string());
        params_vec.push(Value::Text(encode_json_param(&locked_vec)?));
    }
    if query.starred_only {
        wheres.push("COALESCE(m.is_starred, 0) = 1".to_string());
    }
    if let Some(from_me) = query.from_me {
        wheres.push("m.is_from_me = ?".to_string());
        params_vec.push(Value::Integer(i64::from(from_me)));
    }
    if let Some(ref media_kind) = query.media_type {
        append_media_type_filter(media_kind, wheres, params_vec);
    }

    let expanded_allowed = if let Some(ref allowed) = query.allowed_chats {
        let exp = expand_allowed_jids(conn, allowed)?;
        if exp.is_empty() {
            return Ok(None);
        }
        wheres.push("m.chat_jid IN (SELECT value FROM json_each(?))".to_string());
        params_vec.push(Value::Text(encode_json_param(&exp)?));
        Some(exp.into_iter().collect::<HashSet<String>>())
    } else {
        None
    };

    Ok(Some((locked_set, expanded_allowed)))
}

fn append_text_and_time_filters(
    query: &MessageQuery,
    id_sql: &mut String,
    wheres: &mut Vec<String>,
    params_vec: &mut Vec<Value>,
) -> bool {
    let mut has_fts_join = false;
    if let Some(ref text_query) = query.query {
        let trimmed = text_query.trim();
        if !trimmed.is_empty() {
            if let Some(fts_query) = build_fts_query(trimmed) {
                id_sql.push_str("JOIN messages_fts ON messages_fts.rowid = m.rowid\n");
                wheres.push("messages_fts MATCH ?".to_string());
                params_vec.push(Value::Text(fts_query));
                has_fts_join = true;
            } else {
                append_like_fallback_filter(trimmed, wheres, params_vec);
            }
        }
    }

    if let Some(after) = query.after {
        wheres.push("m.timestamp > ?".to_string());
        params_vec.push(Value::Integer(after.timestamp()));
    }
    if let Some(before) = query.before {
        wheres.push("m.timestamp < ?".to_string());
        params_vec.push(Value::Integer(before.timestamp()));
    }
    has_fts_join
}

fn append_chat_filter(
    conn: &Connection,
    query: &MessageQuery,
    expanded_allowed: Option<&HashSet<String>>,
    locked_set: &HashSet<String>,
    wheres: &mut Vec<String>,
    params_vec: &mut Vec<Value>,
) -> AppResult<bool> {
    let Some(ref chat_jid) = query.chat_jid else {
        return Ok(true);
    };
    let trimmed = chat_jid.trim();
    if trimmed.is_empty() {
        return Ok(true);
    }

    let (chat_variants, matched_by_name) =
        resolve_chat_filter_jids(conn, trimmed, query.include_locked, locked_set)?;
    if chat_variants.is_empty() {
        return Ok(false);
    }
    if matched_by_name
        && let Some(allow_set) = expanded_allowed
        && !chat_variants.iter().any(|v| allow_set.contains(v))
    {
        return Err(AppError::Validation(format!(
            "chat '{trimmed}' is not in the configured --allow-chats allowlist"
        )));
    }
    if chat_variants.len() == 1 {
        wheres.push("m.chat_jid = ?".to_string());
        params_vec.push(Value::Text(chat_variants[0].clone()));
    } else {
        wheres.push("m.chat_jid IN (SELECT value FROM json_each(?))".to_string());
        params_vec.push(Value::Text(encode_json_param(&chat_variants)?));
    }
    Ok(true)
}

fn append_sender_filter(
    conn: &Connection,
    query: &MessageQuery,
    locked_set: &HashSet<String>,
    id_sql: &mut String,
    wheres: &mut Vec<String>,
    params_vec: &mut Vec<Value>,
) -> AppResult<bool> {
    let Some(ref sender_raw) = query.sender_phone_number else {
        return Ok(true);
    };
    let trimmed = sender_raw.trim();
    if trimmed.is_empty() {
        return Ok(true);
    }

    match resolve_sender_filter(conn, trimmed, query.include_locked, locked_set)? {
        ResolvedSenderFilter::Empty => return Ok(false),
        ResolvedSenderFilter::PhonePrefix(digits) => {
            id_sql.push_str("LEFT JOIN lid_mappings lm_sender ON m.sender = lm_sender.lid\n");
            wheres.push(
                "(m.sender = ? OR m.sender LIKE ? ESCAPE '\\' OR lm_sender.phone = ? OR lm_sender.pn_jid LIKE ? ESCAPE '\\')"
                    .to_string(),
            );
            params_vec.push(Value::Text(digits.clone()));
            params_vec.push(Value::Text(format!("{digits}@%")));
            params_vec.push(Value::Text(digits.clone()));
            params_vec.push(Value::Text(format!("{digits}@%")));
        }
        ResolvedSenderFilter::Jids(variants) => {
            wheres.push("m.sender IN (SELECT value FROM json_each(?))".to_string());
            params_vec.push(Value::Text(encode_json_param(&variants)?));
        }
    }
    Ok(true)
}

fn fetch_winner_rowids(
    conn: &Connection,
    id_sql: &str,
    params_vec: Vec<Value>,
) -> AppResult<Vec<(i64, String, String)>> {
    let mut id_stmt = conn.prepare(id_sql)?;
    let winners = id_stmt
        .query_map(params_from_iter(params_vec), |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(winners)
}

fn hydrate_message_winners(
    conn: &Connection,
    winners: Vec<(i64, String, String)>,
    use_bm25: bool,
) -> AppResult<Vec<MessageRecord>> {
    let rowids: Vec<i64> = winners.iter().map(|(rowid, _, _)| *rowid).collect();
    let rowids_json = encode_json_param(&rowids)?;
    let mut stmt = conn.prepare_cached(HYDRATE_MESSAGES_SQL)?;
    let mut records = stmt
        .query_map([&rowids_json], map_message_row)?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);

    if use_bm25 {
        let rank_map: HashMap<(String, String), usize> = winners
            .into_iter()
            .enumerate()
            .map(|(idx, (_, id, chat))| ((id, chat), idx))
            .collect();
        records.sort_by_key(|rec| {
            rank_map
                .get(&(rec.id.clone(), rec.chat_jid.clone()))
                .copied()
                .unwrap_or(usize::MAX)
        });
    }
    Ok(records)
}

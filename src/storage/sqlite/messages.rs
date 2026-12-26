use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, params, params_from_iter, types::Value};

use super::SqliteMessageStore;
use super::search::{
    ResolvedSenderFilter, append_media_type_filter, build_fts_query, resolve_chat_filter_jids,
    resolve_sender_filter, truncate_content_around_query,
};
use super::types::{
    BASE_MESSAGE_SELECT, MSG_NOT_LOCKED_PREDICATE, UpsertMessage, attach_reactions,
    collect_locked_chat_jids, expand_allowed_jids, expand_single_jid, map_message_row, ts_to_utc,
};
use crate::domain::jid::is_group_jid;
use crate::domain::models::{
    MessageContext, MessageQuery, MessageRecord, MessageSortBy, ReactionRecord,
};
use crate::error::{AppError, AppResult};

impl SqliteMessageStore {
    pub fn set_message_starred(
        &self,
        chat_jid: &str,
        message_id: &str,
        starred: bool,
    ) -> AppResult<()> {
        let conn = self.write_conn()?;
        let variants = expand_single_jid(&conn, chat_jid)?;
        if variants.is_empty() {
            return Ok(());
        }
        let ph = vec!["?"; variants.len()].join(", ");
        let sql = format!("UPDATE messages SET is_starred = ? WHERE id = ? AND chat_jid IN ({ph})");
        let mut params_vec = Vec::with_capacity(2 + variants.len());
        params_vec.push(Value::Integer(i64::from(starred)));
        params_vec.push(Value::Text(message_id.trim().to_string()));
        for c in variants {
            params_vec.push(Value::Text(c));
        }
        conn.execute(&sql, params_from_iter(params_vec))?;
        Ok(())
    }

    pub fn delete_message_local(&self, chat_jid: &str, message_id: &str) -> AppResult<()> {
        let conn = self.write_conn()?;
        let variants = expand_single_jid(&conn, chat_jid)?;
        if variants.is_empty() {
            return Ok(());
        }
        let ph = vec!["?"; variants.len()].join(", ");
        let sql = format!("DELETE FROM messages WHERE id = ? AND chat_jid IN ({ph})");
        let mut params_vec = Vec::with_capacity(1 + variants.len());
        params_vec.push(Value::Text(message_id.trim().to_string()));
        for c in variants {
            params_vec.push(Value::Text(c));
        }
        conn.execute(&sql, params_from_iter(params_vec))?;
        Ok(())
    }

    pub fn upsert_reaction(
        &self,
        chat_jid: &str,
        message_id: &str,
        sender: &str,
        emoji: &str,
        timestamp: DateTime<Utc>,
    ) -> AppResult<()> {
        let conn = self.write_conn()?;
        let chat_variants = expand_single_jid(&conn, chat_jid)?;
        let sender_variants = expand_single_jid(&conn, sender)?;
        if chat_variants.is_empty() || sender_variants.is_empty() {
            return Ok(());
        }

        let emoji_trim = emoji.trim();
        if emoji_trim.is_empty() {
            let chat_ph = vec!["?"; chat_variants.len()].join(", ");
            let sender_ph = vec!["?"; sender_variants.len()].join(", ");
            let sql = format!(
                "DELETE FROM reactions WHERE message_id = ? AND chat_jid IN ({chat_ph}) AND sender IN ({sender_ph})"
            );
            let mut params_vec =
                Vec::with_capacity(1 + chat_variants.len() + sender_variants.len());
            params_vec.push(Value::Text(message_id.trim().to_string()));
            for c in chat_variants {
                params_vec.push(Value::Text(c));
            }
            for s in sender_variants {
                params_vec.push(Value::Text(s));
            }
            conn.execute(&sql, params_from_iter(params_vec))?;
        } else {
            let chat_ph = vec!["?"; chat_variants.len()].join(", ");
            let find_chat_sql = format!(
                "SELECT chat_jid FROM messages WHERE id = ? AND chat_jid IN ({chat_ph}) LIMIT 1"
            );
            let mut lookup_params = Vec::with_capacity(1 + chat_variants.len());
            lookup_params.push(Value::Text(message_id.trim().to_string()));
            for c in &chat_variants {
                lookup_params.push(Value::Text(c.clone()));
            }
            let canonical_chat: String = conn
                .query_row(&find_chat_sql, params_from_iter(lookup_params), |r| {
                    r.get(0)
                })
                .optional()?
                .unwrap_or_else(|| chat_jid.trim().to_string());

            conn.execute(
                r#"
                INSERT INTO reactions (message_id, chat_jid, sender, emoji, timestamp)
                VALUES (?1, ?2, ?3, ?4, ?5)
                ON CONFLICT(message_id, chat_jid, sender) DO UPDATE SET
                    emoji = excluded.emoji,
                    timestamp = excluded.timestamp
                "#,
                params![
                    message_id.trim(),
                    canonical_chat,
                    sender.trim(),
                    emoji_trim,
                    timestamp.timestamp()
                ],
            )?;
        }
        Ok(())
    }

    pub fn get_reactions(
        &self,
        chat_jid: &str,
        message_id: &str,
    ) -> AppResult<Vec<ReactionRecord>> {
        let conn = self.read_conn()?;
        let chat_variants = expand_single_jid(&conn, chat_jid)?;
        if chat_variants.is_empty() {
            return Ok(Vec::new());
        }
        let chat_ph = vec!["?"; chat_variants.len()].join(", ");
        let sql = format!(
            r#"
            SELECT COALESCE(lm.pn_jid, r.sender), r.emoji, r.timestamp
            FROM reactions r
            LEFT JOIN lid_mappings lm ON r.sender = lm.lid
            WHERE r.message_id = ? AND r.chat_jid IN ({chat_ph})
            ORDER BY r.timestamp ASC
            "#
        );
        let mut params_vec = Vec::with_capacity(1 + chat_variants.len());
        params_vec.push(Value::Text(message_id.trim().to_string()));
        for c in chat_variants {
            params_vec.push(Value::Text(c));
        }
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(params_vec), |row| {
            let ts: i64 = row.get(2)?;
            Ok(ReactionRecord {
                sender: row.get(0)?,
                emoji: row.get(1)?,
                timestamp: ts_to_utc(ts),
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(AppError::from)
    }

    pub fn apply_message_edit(
        &self,
        chat_jid: &str,
        message_id: &str,
        new_content: &str,
    ) -> AppResult<()> {
        let conn = self.write_conn()?;
        let chat_variants = expand_single_jid(&conn, chat_jid)?;
        if chat_variants.is_empty() {
            return Ok(());
        }
        let chat_ph = vec!["?"; chat_variants.len()].join(", ");
        let sql = format!(
            r#"
            UPDATE messages
            SET content = ?, is_edited = 1
            WHERE id = ? AND chat_jid IN ({chat_ph})
            "#
        );
        let mut params_vec = Vec::with_capacity(2 + chat_variants.len());
        params_vec.push(Value::Text(new_content.to_string()));
        params_vec.push(Value::Text(message_id.trim().to_string()));
        for c in chat_variants {
            params_vec.push(Value::Text(c));
        }
        conn.execute(&sql, params_from_iter(params_vec))?;
        Ok(())
    }

    pub fn mark_message_deleted(&self, chat_jid: &str, message_id: &str) -> AppResult<()> {
        let conn = self.write_conn()?;
        let chat_variants = expand_single_jid(&conn, chat_jid)?;
        if chat_variants.is_empty() {
            return Ok(());
        }
        let chat_ph = vec!["?"; chat_variants.len()].join(", ");
        let sql = format!(
            r#"
            UPDATE messages
            SET content = '',
                is_deleted = 1,
                media_type = NULL,
                filename = NULL,
                mime_type = NULL,
                direct_path = NULL,
                media_url = NULL,
                media_key = NULL,
                file_sha256 = NULL,
                file_enc_sha256 = NULL,
                file_length = NULL,
                sticker_audio_json = NULL
            WHERE id = ? AND chat_jid IN ({chat_ph})
            "#
        );
        let mut params_vec = Vec::with_capacity(1 + chat_variants.len());
        params_vec.push(Value::Text(message_id.trim().to_string()));
        for c in chat_variants {
            params_vec.push(Value::Text(c));
        }
        conn.execute(&sql, params_from_iter(params_vec))?;
        Ok(())
    }

    pub fn upsert_message(&self, msg: &UpsertMessage) -> AppResult<()> {
        self.upsert_messages_batch_with_unread(std::slice::from_ref(msg), false)
    }

    /// Inserts or updates a live message, updating `unread_count` when it is newly received.
    pub fn upsert_live_message(&self, msg: &UpsertMessage) -> AppResult<()> {
        self.upsert_messages_batch_with_unread(std::slice::from_ref(msg), true)
    }

    /// Inserts or updates a batch of messages and their chats in a single WAL transaction.
    pub fn upsert_messages_batch(&self, messages: &[UpsertMessage]) -> AppResult<()> {
        self.upsert_messages_batch_with_unread(messages, false)
    }

    /// Inserts or updates a batch of messages; when `track_unread` is true, increments `unread_count`
    /// for newly inserted inbound messages and clears it on outbound self messages.
    pub fn upsert_messages_batch_with_unread(
        &self,
        messages: &[UpsertMessage],
        track_unread: bool,
    ) -> AppResult<()> {
        if messages.is_empty() {
            return Ok(());
        }

        let mut conn = self.write_conn()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let now = Utc::now().timestamp();

        {
            let mut exists_stmt =
                tx.prepare_cached("SELECT 1 FROM messages WHERE id = ?1 AND chat_jid = ?2")?;

            let mut chat_stmt = tx.prepare_cached(
                r#"
                INSERT INTO chats (jid, name, is_group, last_message_time, updated_at)
                VALUES (?1, ?2, ?3, ?4, ?5)
                ON CONFLICT(jid) DO UPDATE SET
                    name = COALESCE(NULLIF(excluded.name, ''), chats.name),
                    last_message_time = CASE
                        WHEN chats.last_message_time IS NULL THEN excluded.last_message_time
                        WHEN excluded.last_message_time > chats.last_message_time THEN excluded.last_message_time
                        ELSE chats.last_message_time
                    END,
                    updated_at = excluded.updated_at
                "#,
            )?;

            let mut inc_unread_stmt = tx.prepare_cached(
                "UPDATE chats SET unread_count = unread_count + 1, is_archived = 0, updated_at = ?2 WHERE jid = ?1",
            )?;

            let mut clear_unread_stmt = tx.prepare_cached(
                "UPDATE chats SET unread_count = 0, marked_as_unread = 0, updated_at = ?2 WHERE jid = ?1",
            )?;

            let mut msg_stmt = tx.prepare_cached(
                r#"
                INSERT INTO messages (
                    id, chat_jid, sender, content, timestamp, is_from_me,
                    media_type, filename, mime_type,
                    quoted_message_id, is_edited, is_deleted, is_forwarded,
                    direct_path, media_url, media_key, file_sha256, file_enc_sha256, file_length,
                    sticker_audio_json
                )
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)
                ON CONFLICT(id, chat_jid) DO UPDATE SET
                    sender = excluded.sender,
                    content = CASE
                        WHEN messages.is_deleted = 1 THEN messages.content
                        WHEN excluded.content <> '' THEN excluded.content
                        ELSE messages.content
                    END,
                    timestamp = excluded.timestamp,
                    is_from_me = excluded.is_from_me,
                    media_type = COALESCE(excluded.media_type, messages.media_type),
                    filename = COALESCE(excluded.filename, messages.filename),
                    mime_type = COALESCE(excluded.mime_type, messages.mime_type),
                    quoted_message_id = COALESCE(excluded.quoted_message_id, messages.quoted_message_id),
                    is_edited = MAX(messages.is_edited, excluded.is_edited),
                    is_deleted = MAX(messages.is_deleted, excluded.is_deleted),
                    is_forwarded = MAX(messages.is_forwarded, excluded.is_forwarded),
                    direct_path = COALESCE(excluded.direct_path, messages.direct_path),
                    media_url = COALESCE(excluded.media_url, messages.media_url),
                    media_key = COALESCE(excluded.media_key, messages.media_key),
                    file_sha256 = COALESCE(excluded.file_sha256, messages.file_sha256),
                    file_enc_sha256 = COALESCE(excluded.file_enc_sha256, messages.file_enc_sha256),
                    file_length = COALESCE(excluded.file_length, messages.file_length),
                    sticker_audio_json = COALESCE(excluded.sticker_audio_json, messages.sticker_audio_json)
                "#,
            )?;

            for msg in messages {
                let already_exists = if track_unread {
                    exists_stmt
                        .query_row(params![msg.id, msg.chat_jid], |r| r.get::<_, i64>(0))
                        .optional()?
                        .is_some()
                } else {
                    true
                };

                let ts = msg.timestamp.timestamp();
                let is_group = i64::from(is_group_jid(&msg.chat_jid));
                chat_stmt.execute(params![msg.chat_jid, msg.chat_name, is_group, ts, now])?;

                let file_len = msg.file_length.map(|v| v as i64);
                let sticker_audio_json = msg
                    .sticker_audio
                    .as_ref()
                    .and_then(|sa| serde_json::to_string(sa).ok());
                msg_stmt.execute(params![
                    msg.id,
                    msg.chat_jid,
                    msg.sender,
                    msg.content,
                    ts,
                    i64::from(msg.is_from_me),
                    msg.media_type,
                    msg.filename,
                    msg.mime_type,
                    msg.quoted_message_id,
                    i64::from(msg.is_edited),
                    i64::from(msg.is_deleted),
                    i64::from(msg.is_forwarded),
                    msg.direct_path,
                    msg.media_url,
                    msg.media_key,
                    msg.file_sha256,
                    msg.file_enc_sha256,
                    file_len,
                    sticker_audio_json,
                ])?;

                if track_unread
                    && !already_exists
                    && msg.chat_jid != "status@broadcast"
                    && !msg.chat_jid.ends_with("@broadcast")
                {
                    let variants = expand_single_jid(&tx, &msg.chat_jid)?;
                    if msg.is_from_me {
                        for jid in &variants {
                            clear_unread_stmt.execute(params![jid, now])?;
                        }
                    } else {
                        for jid in &variants {
                            inc_unread_stmt.execute(params![jid, now])?;
                        }
                    }
                }
            }
        }

        tx.commit()?;
        Ok(())
    }

    /// Queries and ranks stored messages using multi-column FTS5 (`content` + `filename`),
    /// optional BM25 relevance scoring, one-call contact/group name resolution, media-type
    /// filters, two-phase deferred hydration, and match-centered snippet truncation.
    pub fn list_messages(&self, query: &MessageQuery) -> AppResult<Vec<MessageRecord>> {
        let conn = self.read_conn()?;
        let limit = query.limit.clamp(1, 200) as i64;
        let offset = (query.page.saturating_mul(limit as usize)) as i64;

        let mut id_sql = String::from("SELECT m.rowid, m.id, m.chat_jid FROM messages m\n");
        let mut wheres = Vec::new();
        let mut params_vec: Vec<Value> = Vec::new();

        let locked_vec = if query.include_locked {
            Vec::new()
        } else {
            collect_locked_chat_jids(&conn)?
        };
        let locked_set: HashSet<String> = locked_vec.iter().cloned().collect();

        if !locked_vec.is_empty() {
            let placeholders = vec!["?"; locked_vec.len()].join(", ");
            wheres.push(format!("m.chat_jid NOT IN ({placeholders})"));
            for jid in locked_vec {
                params_vec.push(Value::Text(jid));
            }
        }
        if query.starred_only {
            wheres.push("COALESCE(m.is_starred, 0) = 1".to_string());
        }
        if let Some(from_me) = query.from_me {
            wheres.push("m.is_from_me = ?".to_string());
            params_vec.push(Value::Integer(i64::from(from_me)));
        }
        if let Some(ref media_kind) = query.media_type {
            append_media_type_filter(media_kind, &mut wheres, &mut params_vec);
        }

        let expanded_allowed = if let Some(ref allowed) = query.allowed_chats {
            let exp = expand_allowed_jids(&conn, allowed)?;
            if exp.is_empty() {
                return Ok(Vec::new());
            }
            let placeholders = vec!["?"; exp.len()].join(", ");
            wheres.push(format!("m.chat_jid IN ({placeholders})"));
            for jid in &exp {
                params_vec.push(Value::Text(jid.clone()));
            }
            Some(exp.into_iter().collect::<HashSet<String>>())
        } else {
            None
        };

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
                    wheres.push(
                        "(LOWER(m.content) LIKE LOWER(?) OR LOWER(COALESCE(m.filename, '')) LIKE LOWER(?))"
                            .to_string(),
                    );
                    let pat = format!("%{trimmed}%");
                    params_vec.push(Value::Text(pat.clone()));
                    params_vec.push(Value::Text(pat));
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
        if let Some(ref chat_jid) = query.chat_jid {
            let trimmed = chat_jid.trim();
            if !trimmed.is_empty() {
                let (chat_variants, matched_by_name) =
                    resolve_chat_filter_jids(&conn, trimmed, query.include_locked, &locked_set)?;
                if chat_variants.is_empty() {
                    return Ok(Vec::new());
                }
                if matched_by_name
                    && let Some(ref allow_set) = expanded_allowed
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
                    let placeholders = vec!["?"; chat_variants.len()].join(", ");
                    wheres.push(format!("m.chat_jid IN ({placeholders})"));
                    for v in chat_variants {
                        params_vec.push(Value::Text(v));
                    }
                }
            }
        }
        if let Some(ref sender_raw) = query.sender_phone_number {
            let trimmed = sender_raw.trim();
            if !trimmed.is_empty() {
                match resolve_sender_filter(&conn, trimmed, query.include_locked, &locked_set)? {
                    ResolvedSenderFilter::Empty => return Ok(Vec::new()),
                    ResolvedSenderFilter::PhonePrefix(digits) => {
                        id_sql.push_str(
                            "LEFT JOIN lid_mappings lm_sender ON m.sender = lm_sender.lid\n",
                        );
                        wheres.push(
                            "(m.sender = ? OR m.sender LIKE ? OR lm_sender.phone = ? OR lm_sender.pn_jid LIKE ?)"
                                .to_string(),
                        );
                        params_vec.push(Value::Text(digits.clone()));
                        params_vec.push(Value::Text(format!("{digits}@%")));
                        params_vec.push(Value::Text(digits.clone()));
                        params_vec.push(Value::Text(format!("{digits}@%")));
                    }
                    ResolvedSenderFilter::Jids(variants) => {
                        let placeholders = vec!["?"; variants.len()].join(", ");
                        wheres.push(format!("m.sender IN ({placeholders})"));
                        for v in variants {
                            params_vec.push(Value::Text(v));
                        }
                    }
                }
            }
        }

        if !wheres.is_empty() {
            id_sql.push_str("WHERE ");
            id_sql.push_str(&wheres.join(" AND "));
            id_sql.push('\n');
        }

        let use_bm25 = has_fts_join && query.sort_by == MessageSortBy::Relevance;
        if use_bm25 {
            id_sql.push_str(
                "ORDER BY bm25(messages_fts, 1.0, 2.0) ASC, m.timestamp DESC\nLIMIT ? OFFSET ?",
            );
        } else {
            id_sql.push_str("ORDER BY m.timestamp DESC\nLIMIT ? OFFSET ?");
        }
        params_vec.push(Value::Integer(limit));
        params_vec.push(Value::Integer(offset));

        let winners: Vec<(i64, String, String)> = {
            let mut id_stmt = conn.prepare(&id_sql)?;
            id_stmt
                .query_map(params_from_iter(params_vec), |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?
        };

        if winners.is_empty() {
            return Ok(Vec::new());
        }

        let rowid_placeholders = vec!["?"; winners.len()].join(", ");
        let hydrate_sql = format!(
            "{BASE_MESSAGE_SELECT}WHERE m.rowid IN ({rowid_placeholders})\nORDER BY m.timestamp DESC"
        );
        let hydrate_params: Vec<Value> = winners
            .iter()
            .map(|(rowid, _, _)| Value::Integer(*rowid))
            .collect();
        let mut stmt = conn.prepare(&hydrate_sql)?;
        let mut records = stmt
            .query_map(params_from_iter(hydrate_params), map_message_row)?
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

        attach_reactions(&conn, &mut records)?;

        if let Some(max_chars) = query.max_content_chars {
            for rec in &mut records {
                rec.content =
                    truncate_content_around_query(&rec.content, query.query.as_deref(), max_chars);
            }
        }

        Ok(records)
    }

    pub fn get_last_interaction(&self, jid: &str) -> AppResult<Option<MessageRecord>> {
        self.get_last_interaction_with_lock(jid, false)
    }

    pub fn get_last_interaction_with_lock(
        &self,
        jid: &str,
        include_locked: bool,
    ) -> AppResult<Option<MessageRecord>> {
        let conn = self.read_conn()?;
        let variants = expand_single_jid(&conn, jid)?;
        if variants.is_empty() {
            return Ok(None);
        }
        let ph = vec!["?"; variants.len()].join(", ");
        let lock_clause = if include_locked {
            String::new()
        } else {
            format!(" AND {MSG_NOT_LOCKED_PREDICATE}")
        };
        let sql = format!(
            r#"
            {BASE_MESSAGE_SELECT}
            WHERE (m.sender IN ({ph}) OR m.chat_jid IN ({ph})){lock_clause}
            ORDER BY m.timestamp DESC
            LIMIT 1
            "#
        );

        let mut params_vec = Vec::with_capacity(variants.len() * 2);
        for v in &variants {
            params_vec.push(Value::Text(v.clone()));
        }
        for v in variants {
            params_vec.push(Value::Text(v));
        }

        let mut msg = conn
            .query_row(&sql, params_from_iter(params_vec), map_message_row)
            .optional()?;
        if let Some(ref mut m) = msg {
            let slice = std::slice::from_mut(m);
            attach_reactions(&conn, slice)?;
        }
        Ok(msg)
    }

    pub fn get_message_context(
        &self,
        message_id: &str,
        before: usize,
        after: usize,
    ) -> AppResult<MessageContext> {
        self.get_message_context_scoped_with_lock(message_id, before, after, None, None, false)
    }

    pub fn get_message_context_scoped(
        &self,
        message_id: &str,
        before: usize,
        after: usize,
        chat_jid: Option<&str>,
        allowed_chats: Option<&HashSet<String>>,
    ) -> AppResult<MessageContext> {
        self.get_message_context_scoped_with_lock(
            message_id,
            before,
            after,
            chat_jid,
            allowed_chats,
            false,
        )
    }

    pub fn get_message_context_scoped_with_lock(
        &self,
        message_id: &str,
        before: usize,
        after: usize,
        chat_jid: Option<&str>,
        allowed_chats: Option<&HashSet<String>>,
        include_locked: bool,
    ) -> AppResult<MessageContext> {
        let conn = self.read_conn()?;
        let mut wheres = vec!["m.id = ?".to_string()];
        let mut params_vec = vec![Value::Text(message_id.trim().to_string())];

        if !include_locked {
            wheres.push(MSG_NOT_LOCKED_PREDICATE.to_string());
        }

        if let Some(cj) = chat_jid.map(str::trim).filter(|s| !s.is_empty()) {
            let chat_variants = expand_single_jid(&conn, cj)?;
            if chat_variants.is_empty() {
                return Err(AppError::NotFound(format!(
                    "message '{message_id}' not found"
                )));
            }
            let ph = vec!["?"; chat_variants.len()].join(", ");
            wheres.push(format!("m.chat_jid IN ({ph})"));
            for v in chat_variants {
                params_vec.push(Value::Text(v));
            }
        }

        if let Some(allowed) = allowed_chats {
            let expanded = expand_allowed_jids(&conn, allowed)?;
            if expanded.is_empty() {
                return Err(AppError::Validation(format!(
                    "message '{message_id}' is not in the configured --allow-chats allowlist"
                )));
            }
            let ph = vec!["?"; expanded.len()].join(", ");
            wheres.push(format!("m.chat_jid IN ({ph})"));
            for v in expanded {
                params_vec.push(Value::Text(v));
            }
        }

        let target_sql = format!(
            r#"
            {BASE_MESSAGE_SELECT}
            WHERE {}
            LIMIT 1
            "#,
            wheres.join(" AND ")
        );

        let mut target = conn
            .query_row(&target_sql, params_from_iter(params_vec), map_message_row)
            .optional()?
            .ok_or_else(|| AppError::NotFound(format!("message '{message_id}' not found")))?;

        let target_ts = target.timestamp.timestamp();

        let before_sql = format!(
            r#"
            {BASE_MESSAGE_SELECT}
            WHERE m.chat_jid = ?1 AND (m.timestamp < ?2 OR (m.timestamp = ?2 AND m.id < ?3))
            ORDER BY m.timestamp DESC, m.id DESC
            LIMIT ?4
            "#
        );

        let mut before_stmt = conn.prepare(&before_sql)?;
        let mut before_msgs: Vec<MessageRecord> = before_stmt
            .query_map(
                params![
                    target.chat_jid,
                    target_ts,
                    target.id,
                    before.min(100) as i64
                ],
                map_message_row,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        before_msgs.reverse();

        let after_sql = format!(
            r#"
            {BASE_MESSAGE_SELECT}
            WHERE m.chat_jid = ?1 AND (m.timestamp > ?2 OR (m.timestamp = ?2 AND m.id > ?3))
            ORDER BY m.timestamp ASC, m.id ASC
            LIMIT ?4
            "#
        );

        let mut after_stmt = conn.prepare(&after_sql)?;
        let mut after_msgs: Vec<MessageRecord> = after_stmt
            .query_map(
                params![target.chat_jid, target_ts, target.id, after.min(100) as i64],
                map_message_row,
            )?
            .collect::<Result<Vec<_>, _>>()?;

        drop(before_stmt);
        drop(after_stmt);

        attach_reactions(&conn, std::slice::from_mut(&mut target))?;
        attach_reactions(&conn, &mut before_msgs)?;
        attach_reactions(&conn, &mut after_msgs)?;

        Ok(MessageContext {
            message: target,
            before: before_msgs,
            after: after_msgs,
        })
    }

    pub fn get_message_by_id_and_chat(
        &self,
        message_id: &str,
        chat_jid: &str,
    ) -> AppResult<Option<MessageRecord>> {
        let conn = self.read_conn()?;
        let chat_variants = expand_single_jid(&conn, chat_jid)?;
        if chat_variants.is_empty() {
            return Ok(None);
        }
        let ph = vec!["?"; chat_variants.len()].join(", ");
        let sql = format!(
            r#"
            {BASE_MESSAGE_SELECT}
            WHERE m.id = ? AND m.chat_jid IN ({ph})
            LIMIT 1
            "#
        );
        let mut params_vec = Vec::with_capacity(1 + chat_variants.len());
        params_vec.push(Value::Text(message_id.trim().to_string()));
        for c in chat_variants {
            params_vec.push(Value::Text(c));
        }

        let mut msg = conn
            .query_row(&sql, params_from_iter(params_vec), map_message_row)
            .optional()?;
        if let Some(ref mut m) = msg {
            attach_reactions(&conn, std::slice::from_mut(m))?;
        }
        Ok(msg)
    }

    /// Returns the oldest persisted message in `chat_jid`, used for on-demand history backfill.
    pub fn get_oldest_message_in_chat(&self, chat_jid: &str) -> AppResult<Option<MessageRecord>> {
        let conn = self.read_conn()?;
        let chat_variants = expand_single_jid(&conn, chat_jid)?;
        if chat_variants.is_empty() {
            return Ok(None);
        }
        let ph = vec!["?"; chat_variants.len()].join(", ");
        let sql = format!(
            r#"
            {BASE_MESSAGE_SELECT}
            WHERE m.chat_jid IN ({ph})
            ORDER BY m.timestamp ASC, m.id ASC
            LIMIT 1
            "#
        );
        conn.query_row(&sql, params_from_iter(chat_variants), map_message_row)
            .optional()
            .map_err(AppError::from)
    }
}

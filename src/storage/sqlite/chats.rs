use std::collections::HashSet;

use chrono::Utc;
use rusqlite::{OptionalExtension, params, params_from_iter, types::Value};

use super::SqliteMessageStore;
use super::types::{
    CHAT_DISPLAY_NAME_EXPR, CHAT_NOT_LOCKED_PREDICATE, CHAT_STATE_SELECT_COLS, ChatStatePatch,
    UpsertChat, expand_allowed_jids, expand_single_jid, map_chat_row,
};
use crate::domain::jid::is_group_jid;
use crate::domain::models::{ChatListQuery, ChatSortBy, ChatSummary};
use crate::error::{AppError, AppResult};

impl SqliteMessageStore {
    pub fn upsert_chat(&self, chat: UpsertChat<'_>) -> AppResult<()> {
        let conn = self.write_conn()?;
        let now = Utc::now().timestamp();
        let last_ts = chat.last_message_time.map(|dt| dt.timestamp());
        let is_group = i64::from(is_group_jid(chat.jid));

        conn.execute(
            r#"
            INSERT INTO chats (jid, name, is_group, last_message_time, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5)
            ON CONFLICT(jid) DO UPDATE SET
                name = COALESCE(NULLIF(excluded.name, ''), chats.name),
                last_message_time = CASE
                    WHEN excluded.last_message_time IS NULL THEN chats.last_message_time
                    WHEN chats.last_message_time IS NULL THEN excluded.last_message_time
                    WHEN excluded.last_message_time > chats.last_message_time THEN excluded.last_message_time
                    ELSE chats.last_message_time
                END,
                updated_at = excluded.updated_at
            "#,
            params![chat.jid, chat.name, is_group, last_ts, now],
        )?;
        Ok(())
    }

    pub fn upsert_chat_state(&self, chat_jid: &str, patch: &ChatStatePatch) -> AppResult<()> {
        let trimmed = chat_jid.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        let conn = self.write_conn()?;
        let now = Utc::now().timestamp();
        let variants = expand_single_jid(&conn, trimmed)?;
        if variants.is_empty() {
            return Ok(());
        }

        let mut sets = vec!["updated_at = ?".to_string()];
        let mut set_values: Vec<Value> = vec![Value::Integer(now)];

        if let Some(u) = patch.unread_count {
            sets.push("unread_count = ?".to_string());
            set_values.push(Value::Integer(i64::from(u)));
        }
        if let Some(m) = patch.marked_as_unread {
            sets.push("marked_as_unread = ?".to_string());
            set_values.push(Value::Integer(i64::from(m)));
        }
        if let Some(a) = patch.is_archived {
            sets.push("is_archived = ?".to_string());
            set_values.push(Value::Integer(i64::from(a)));
        }
        if let Some(p) = patch.is_pinned {
            sets.push("is_pinned = ?".to_string());
            set_values.push(Value::Integer(i64::from(p)));
        }
        if let Some(mute_opt) = patch.mute_until {
            sets.push("mute_until = ?".to_string());
            set_values.push(match mute_opt {
                Some(ts) => Value::Integer(ts),
                None => Value::Null,
            });
        }
        if let Some(l) = patch.is_locked {
            sets.push("is_locked = ?".to_string());
            set_values.push(Value::Integer(i64::from(l)));
        }

        if sets.len() == 1 {
            return Ok(());
        }

        let ph = vec!["?"; variants.len()].join(", ");
        let mut values = set_values.clone();
        for v in &variants {
            values.push(Value::Text(v.clone()));
        }
        let sql = format!("UPDATE chats SET {} WHERE jid IN ({ph})", sets.join(", "));
        let affected = conn.execute(&sql, params_from_iter(values))?;
        if affected == 0 {
            let is_group = i64::from(is_group_jid(trimmed));
            conn.execute(
                r#"
                INSERT INTO chats (jid, is_group, updated_at)
                VALUES (?1, ?2, ?3)
                ON CONFLICT(jid) DO UPDATE SET updated_at = excluded.updated_at
                "#,
                params![trimmed, is_group, now],
            )?;
            let mut insert_vals = set_values;
            insert_vals.push(Value::Text(trimmed.to_string()));
            let single_sql = format!("UPDATE chats SET {} WHERE jid = ?", sets.join(", "));
            conn.execute(&single_sql, params_from_iter(insert_vals))?;
        }
        Ok(())
    }

    pub fn clear_chat_unread(&self, chat_jid: &str) -> AppResult<()> {
        self.upsert_chat_state(
            chat_jid,
            &ChatStatePatch {
                unread_count: Some(0),
                marked_as_unread: Some(false),
                ..Default::default()
            },
        )
    }

    pub fn set_chat_marked_as_unread(&self, chat_jid: &str, marked: bool) -> AppResult<()> {
        self.upsert_chat_state(
            chat_jid,
            &ChatStatePatch {
                unread_count: if marked { None } else { Some(0) },
                marked_as_unread: Some(marked),
                ..Default::default()
            },
        )
    }

    pub fn set_chat_archived(&self, chat_jid: &str, archived: bool) -> AppResult<()> {
        self.upsert_chat_state(
            chat_jid,
            &ChatStatePatch {
                is_archived: Some(archived),
                ..Default::default()
            },
        )
    }

    pub fn set_chat_pinned(&self, chat_jid: &str, pinned: bool) -> AppResult<()> {
        self.upsert_chat_state(
            chat_jid,
            &ChatStatePatch {
                is_pinned: Some(pinned),
                ..Default::default()
            },
        )
    }

    pub fn set_chat_muted(&self, chat_jid: &str, mute_until: Option<i64>) -> AppResult<()> {
        self.upsert_chat_state(
            chat_jid,
            &ChatStatePatch {
                mute_until: Some(mute_until),
                ..Default::default()
            },
        )
    }

    pub fn set_chat_locked(&self, chat_jid: &str, locked: bool) -> AppResult<()> {
        self.upsert_chat_state(
            chat_jid,
            &ChatStatePatch {
                is_locked: Some(locked),
                ..Default::default()
            },
        )
    }

    /// Returns `true` if `chat_jid` (or any LID/PN equivalent) is currently marked locked.
    pub fn is_chat_locked(&self, chat_jid: &str) -> AppResult<bool> {
        let conn = self.read_conn()?;
        let variants = expand_single_jid(&conn, chat_jid)?;
        if variants.is_empty() {
            return Ok(false);
        }
        let ph = vec!["?"; variants.len()].join(", ");
        let sql = format!("SELECT MAX(COALESCE(is_locked, 0)) FROM chats WHERE jid IN ({ph})");
        let val: Option<i64> = conn
            .query_row(&sql, params_from_iter(variants), |r| r.get(0))
            .optional()?
            .flatten();
        Ok(val.unwrap_or(0) != 0)
    }

    pub fn clear_chat_local(&self, chat_jid: &str, delete_starred: bool) -> AppResult<()> {
        let conn = self.write_conn()?;
        let variants = expand_single_jid(&conn, chat_jid)?;
        if variants.is_empty() {
            return Ok(());
        }
        let ph = vec!["?"; variants.len()].join(", ");
        let sql = if delete_starred {
            format!("DELETE FROM messages WHERE chat_jid IN ({ph})")
        } else {
            format!("DELETE FROM messages WHERE chat_jid IN ({ph}) AND COALESCE(is_starred, 0) = 0")
        };
        conn.execute(&sql, params_from_iter(variants.iter()))?;
        let reset_sql =
            format!("UPDATE chats SET unread_count = 0, marked_as_unread = 0 WHERE jid IN ({ph})");
        conn.execute(&reset_sql, params_from_iter(variants))?;
        Ok(())
    }

    pub fn delete_chat_local(&self, chat_jid: &str) -> AppResult<()> {
        let mut conn = self.write_conn()?;
        let variants = expand_single_jid(&conn, chat_jid)?;
        if variants.is_empty() {
            return Ok(());
        }
        let ph = vec!["?"; variants.len()].join(", ");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute(
            &format!("DELETE FROM reactions WHERE chat_jid IN ({ph})"),
            params_from_iter(variants.iter()),
        )?;
        tx.execute(
            &format!("DELETE FROM messages WHERE chat_jid IN ({ph})"),
            params_from_iter(variants.iter()),
        )?;
        tx.execute(
            &format!("DELETE FROM chats WHERE jid IN ({ph})"),
            params_from_iter(variants.iter()),
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn list_chats(
        &self,
        query: Option<&str>,
        limit: usize,
        page: usize,
        include_last_message: bool,
        sort_by: ChatSortBy,
        include_broadcasts: bool,
    ) -> AppResult<Vec<ChatSummary>> {
        self.list_chats_query(&ChatListQuery {
            query: query.map(str::to_string),
            limit,
            page,
            include_last_message,
            sort_by,
            include_broadcasts,
            ..Default::default()
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn list_chats_scoped(
        &self,
        query: Option<&str>,
        limit: usize,
        page: usize,
        include_last_message: bool,
        sort_by: ChatSortBy,
        include_broadcasts: bool,
        allowed_chats: Option<&HashSet<String>>,
    ) -> AppResult<Vec<ChatSummary>> {
        self.list_chats_query(&ChatListQuery {
            query: query.map(str::to_string),
            limit,
            page,
            include_last_message,
            sort_by,
            include_broadcasts,
            allowed_chats: allowed_chats.cloned(),
            ..Default::default()
        })
    }

    pub fn list_chats_query(&self, opts: &ChatListQuery) -> AppResult<Vec<ChatSummary>> {
        let conn = self.read_conn()?;
        let limit = opts.limit.clamp(1, 200) as i64;
        let offset = (opts.page.saturating_mul(limit as usize)) as i64;

        let order_clause = match opts.sort_by {
            ChatSortBy::Name => {
                format!("ORDER BY LOWER(COALESCE({CHAT_DISPLAY_NAME_EXPR}, c.jid)) ASC")
            }
            ChatSortBy::LastActive => {
                "ORDER BY COALESCE(c.is_pinned, 0) DESC, COALESCE(lm.timestamp, c.last_message_time, 0) DESC".to_string()
            }
        };

        let select_last = if opts.include_last_message {
            "lm.content, COALESCE(lm_s.pn_jid, lm.sender), lm.is_from_me, COALESCE(lm.timestamp, c.last_message_time)"
        } else {
            "NULL, NULL, NULL, COALESCE(lm.timestamp, c.last_message_time)"
        };

        let mut sql = format!(
            r#"
            SELECT
                c.jid,
                {CHAT_DISPLAY_NAME_EXPR} AS display_name,
                c.is_group,
                {select_last},
                {CHAT_STATE_SELECT_COLS}
            FROM chats c
            LEFT JOIN lid_mappings lidm ON c.jid = lidm.lid
            LEFT JOIN chats cp ON lidm.pn_jid = cp.jid
            LEFT JOIN contacts ct_direct ON c.jid = ct_direct.jid
            LEFT JOIN contacts ct ON lidm.pn_jid = ct.jid
            LEFT JOIN messages lm ON lm.rowid = (
                SELECT m2.rowid
                FROM messages m2
                WHERE m2.chat_jid = c.jid
                ORDER BY m2.timestamp DESC
                LIMIT 1
            )
            LEFT JOIN lid_mappings lm_s ON lm.sender = lm_s.lid
            "#
        );

        let mut wheres = Vec::new();
        let mut params_vec: Vec<Value> = Vec::new();

        if opts.locked_only {
            wheres.push(format!("NOT {CHAT_NOT_LOCKED_PREDICATE}"));
        } else if !opts.include_locked {
            wheres.push(CHAT_NOT_LOCKED_PREDICATE.to_string());
        }

        if opts.unread_only {
            wheres.push(
                "(COALESCE(c.unread_count, 0) > 0 OR COALESCE(c.marked_as_unread, 0) = 1)"
                    .to_string(),
            );
        }

        if opts.archived_only {
            wheres.push("COALESCE(c.is_archived, 0) = 1".to_string());
        } else if !opts.include_archived {
            wheres.push("COALESCE(c.is_archived, 0) = 0".to_string());
        }

        if let Some(ref allowed) = opts.allowed_chats {
            let expanded = expand_allowed_jids(&conn, allowed)?;
            if expanded.is_empty() {
                return Ok(Vec::new());
            }
            let placeholders = vec!["?"; expanded.len()].join(", ");
            wheres.push(format!("c.jid IN ({placeholders})"));
            for jid in expanded {
                params_vec.push(Value::Text(jid));
            }
        }

        if !opts.include_broadcasts {
            wheres.push("c.jid <> 'status@broadcast' AND c.jid NOT LIKE '%@broadcast'".to_string());
        }

        if let Some(q) = opts
            .query
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            wheres.push(format!(
                "(LOWER(COALESCE({CHAT_DISPLAY_NAME_EXPR}, '')) LIKE LOWER(?) OR LOWER(c.jid) LIKE LOWER(?) OR LOWER(COALESCE(lidm.pn_jid, '')) LIKE LOWER(?))"
            ));
            let pattern = format!("%{q}%");
            params_vec.push(Value::Text(pattern.clone()));
            params_vec.push(Value::Text(pattern.clone()));
            params_vec.push(Value::Text(pattern));
        }

        if !wheres.is_empty() {
            sql.push_str("WHERE ");
            sql.push_str(&wheres.join(" AND "));
            sql.push('\n');
        }

        sql.push_str(&order_clause);
        sql.push_str("\nLIMIT ? OFFSET ?");
        params_vec.push(Value::Integer(limit));
        params_vec.push(Value::Integer(offset));

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(params_vec), map_chat_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(AppError::from)
    }

    pub fn get_chat(
        &self,
        chat_jid: &str,
        include_last_message: bool,
    ) -> AppResult<Option<ChatSummary>> {
        self.get_chat_with_lock(chat_jid, include_last_message, false)
    }

    pub fn get_chat_with_lock(
        &self,
        chat_jid: &str,
        include_last_message: bool,
        include_locked: bool,
    ) -> AppResult<Option<ChatSummary>> {
        let conn = self.read_conn()?;
        let select_last = if include_last_message {
            "lm.content, COALESCE(lm_s.pn_jid, lm.sender), lm.is_from_me, COALESCE(lm.timestamp, c.last_message_time)"
        } else {
            "NULL, NULL, NULL, COALESCE(lm.timestamp, c.last_message_time)"
        };

        let lock_clause = if include_locked {
            String::new()
        } else {
            format!(" AND {CHAT_NOT_LOCKED_PREDICATE}")
        };

        let sql = format!(
            r#"
            SELECT
                c.jid,
                {CHAT_DISPLAY_NAME_EXPR} AS display_name,
                c.is_group,
                {select_last},
                {CHAT_STATE_SELECT_COLS}
            FROM chats c
            LEFT JOIN lid_mappings lidm ON c.jid = lidm.lid
            LEFT JOIN chats cp ON lidm.pn_jid = cp.jid
            LEFT JOIN contacts ct_direct ON c.jid = ct_direct.jid
            LEFT JOIN contacts ct ON lidm.pn_jid = ct.jid
            LEFT JOIN messages lm ON lm.rowid = (
                SELECT m2.rowid
                FROM messages m2
                WHERE m2.chat_jid = c.jid
                ORDER BY m2.timestamp DESC
                LIMIT 1
            )
            LEFT JOIN lid_mappings lm_s ON lm.sender = lm_s.lid
            WHERE (c.jid = ?1 OR lidm.pn_jid = ?1 OR c.jid IN (SELECT pn_jid FROM lid_mappings WHERE lid = ?1)){lock_clause}
            LIMIT 1
            "#
        );

        conn.query_row(&sql, [chat_jid.trim()], map_chat_row)
            .optional()
            .map_err(AppError::from)
    }

    pub fn get_direct_chat_by_contact(&self, phone_number: &str) -> AppResult<Option<ChatSummary>> {
        self.get_direct_chat_by_contact_with_lock(phone_number, false)
    }

    pub fn get_direct_chat_by_contact_with_lock(
        &self,
        phone_number: &str,
        include_locked: bool,
    ) -> AppResult<Option<ChatSummary>> {
        let conn = self.read_conn()?;
        let digits = phone_number.trim().trim_start_matches('+');
        if digits.is_empty() {
            return Err(AppError::Validation(
                "sender_phone_number must not be empty".to_string(),
            ));
        }
        let like_pattern = format!("%{digits}%");

        let lock_clause = if include_locked {
            String::new()
        } else {
            format!(" AND {CHAT_NOT_LOCKED_PREDICATE}")
        };

        let sql = format!(
            r#"
            SELECT
                c.jid,
                {CHAT_DISPLAY_NAME_EXPR} AS display_name,
                c.is_group,
                lm.content,
                COALESCE(lm_s.pn_jid, lm.sender),
                lm.is_from_me,
                COALESCE(lm.timestamp, c.last_message_time),
                {CHAT_STATE_SELECT_COLS}
            FROM chats c
            LEFT JOIN lid_mappings lidm ON c.jid = lidm.lid
            LEFT JOIN chats cp ON lidm.pn_jid = cp.jid
            LEFT JOIN contacts ct_direct ON c.jid = ct_direct.jid
            LEFT JOIN contacts ct ON lidm.pn_jid = ct.jid
            LEFT JOIN messages lm ON lm.rowid = (
                SELECT m2.rowid
                FROM messages m2
                WHERE m2.chat_jid = c.jid
                ORDER BY m2.timestamp DESC
                LIMIT 1
            )
            LEFT JOIN lid_mappings lm_s ON lm.sender = lm_s.lid
            WHERE c.is_group = 0 AND (c.jid LIKE ?1 OR COALESCE(lidm.pn_jid, '') LIKE ?1){lock_clause}
            LIMIT 1
            "#
        );

        conn.query_row(&sql, [like_pattern], map_chat_row)
            .optional()
            .map_err(AppError::from)
    }

    pub fn get_contact_chats(
        &self,
        jid: &str,
        limit: usize,
        page: usize,
    ) -> AppResult<Vec<ChatSummary>> {
        self.get_contact_chats_scoped_with_lock(jid, limit, page, None, false)
    }

    pub fn get_contact_chats_scoped(
        &self,
        jid: &str,
        limit: usize,
        page: usize,
        allowed_chats: Option<&HashSet<String>>,
    ) -> AppResult<Vec<ChatSummary>> {
        self.get_contact_chats_scoped_with_lock(jid, limit, page, allowed_chats, false)
    }

    pub fn get_contact_chats_scoped_with_lock(
        &self,
        jid: &str,
        limit: usize,
        page: usize,
        allowed_chats: Option<&HashSet<String>>,
        include_locked: bool,
    ) -> AppResult<Vec<ChatSummary>> {
        let conn = self.read_conn()?;
        let limit = limit.clamp(1, 200) as i64;
        let offset = (page.saturating_mul(limit as usize)) as i64;
        let target = jid.trim();

        let mut params_vec: Vec<Value> = vec![
            Value::Text(target.to_string()),
            Value::Text(target.to_string()),
            Value::Text(target.to_string()),
            Value::Text(target.to_string()),
        ];

        let scope_clause = if let Some(allowed) = allowed_chats {
            let expanded = expand_allowed_jids(&conn, allowed)?;
            if expanded.is_empty() {
                return Ok(Vec::new());
            }
            let placeholders = vec!["?"; expanded.len()].join(", ");
            for item in expanded {
                params_vec.push(Value::Text(item));
            }
            format!(" AND c.jid IN ({placeholders})")
        } else {
            String::new()
        };

        let lock_clause = if include_locked {
            String::new()
        } else {
            format!(" AND {CHAT_NOT_LOCKED_PREDICATE}")
        };

        params_vec.push(Value::Integer(limit));
        params_vec.push(Value::Integer(offset));

        let sql = format!(
            r#"
            SELECT DISTINCT
                c.jid,
                {CHAT_DISPLAY_NAME_EXPR} AS display_name,
                c.is_group,
                lm.content,
                COALESCE(lm_s.pn_jid, lm.sender),
                lm.is_from_me,
                COALESCE(lm.timestamp, c.last_message_time) AS sort_ts,
                {CHAT_STATE_SELECT_COLS}
            FROM chats c
            LEFT JOIN lid_mappings lidm ON c.jid = lidm.lid
            LEFT JOIN chats cp ON lidm.pn_jid = cp.jid
            LEFT JOIN contacts ct_direct ON c.jid = ct_direct.jid
            LEFT JOIN contacts ct ON lidm.pn_jid = ct.jid
            LEFT JOIN messages m ON m.chat_jid = c.jid
            LEFT JOIN lid_mappings ms ON m.sender = ms.lid
            LEFT JOIN messages lm ON lm.rowid = (
                SELECT m2.rowid
                FROM messages m2
                WHERE m2.chat_jid = c.jid
                ORDER BY m2.timestamp DESC
                LIMIT 1
            )
            LEFT JOIN lid_mappings lm_s ON lm.sender = lm_s.lid
            WHERE (c.jid = ? OR lidm.pn_jid = ? OR m.sender = ? OR ms.pn_jid = ?){scope_clause}{lock_clause}
            ORDER BY COALESCE(sort_ts, 0) DESC
            LIMIT ? OFFSET ?
            "#
        );

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(params_vec), map_chat_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(AppError::from)
    }
}

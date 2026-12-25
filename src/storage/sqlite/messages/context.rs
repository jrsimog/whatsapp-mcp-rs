//! Point message lookups, last interaction queries, and surrounding thread context hydration.

use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, params};

use crate::domain::models::{MessageContext, MessageRecord};
use crate::error::{AppError, AppResult};
use crate::storage::sqlite::SqliteMessageStore;
use crate::storage::sqlite::types::{
    attach_reactions, base_message_select, encode_json_param, expand_allowed_jids,
    expand_single_jid, map_message_row, msg_not_locked_predicate,
};

const LAST_INTERACTION_SQL: &str = concat!(
    base_message_select!(),
    " WHERE (m.sender IN (SELECT value FROM json_each(?1)) OR m.chat_jid IN (SELECT value FROM json_each(?1)))",
    " AND (?2 = 1 OR ",
    msg_not_locked_predicate!(),
    ") ORDER BY m.timestamp DESC LIMIT 1"
);

const CONTEXT_TARGET_SQL: &str = concat!(
    base_message_select!(),
    " WHERE m.id = ?1",
    " AND (?2 = 1 OR ",
    msg_not_locked_predicate!(),
    ") AND (?3 IS NULL OR m.chat_jid IN (SELECT value FROM json_each(?3)))",
    " AND (?4 IS NULL OR m.chat_jid IN (SELECT value FROM json_each(?4)))",
    " LIMIT 1"
);

const CONTEXT_BEFORE_SQL: &str = concat!(
    base_message_select!(),
    " WHERE m.chat_jid = ?1 AND (m.timestamp < ?2 OR (m.timestamp = ?2 AND m.id < ?3))",
    " ORDER BY m.timestamp DESC, m.id DESC LIMIT ?4"
);

const CONTEXT_AFTER_SQL: &str = concat!(
    base_message_select!(),
    " WHERE m.chat_jid = ?1 AND (m.timestamp > ?2 OR (m.timestamp = ?2 AND m.id > ?3))",
    " ORDER BY m.timestamp ASC, m.id ASC LIMIT ?4"
);

const MESSAGE_BY_ID_AND_CHAT_SQL: &str = concat!(
    base_message_select!(),
    " WHERE m.id = ?1 AND m.chat_jid IN (SELECT value FROM json_each(?2)) LIMIT 1"
);

const OLDEST_MESSAGE_IN_CHAT_SQL: &str = concat!(
    base_message_select!(),
    " WHERE m.chat_jid IN (SELECT value FROM json_each(?1))",
    " ORDER BY m.timestamp ASC, m.id ASC LIMIT 1"
);

impl SqliteMessageStore {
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
        let variants_json = encode_json_param(&variants)?;
        let mut msg = conn
            .prepare_cached(LAST_INTERACTION_SQL)?
            .query_row(
                params![variants_json, i64::from(include_locked)],
                map_message_row,
            )
            .optional()?;
        if let Some(ref mut m) = msg {
            attach_reactions(&conn, std::slice::from_mut(m))?;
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
        let mut target =
            resolve_context_target(&conn, message_id, chat_jid, allowed_chats, include_locked)?;
        let (mut before_msgs, mut after_msgs) =
            fetch_context_neighbors(&conn, &target, before, after)?;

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
        let chat_json = encode_json_param(&chat_variants)?;
        let mut msg = conn
            .prepare_cached(MESSAGE_BY_ID_AND_CHAT_SQL)?
            .query_row(params![message_id.trim(), chat_json], map_message_row)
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
        let chat_json = encode_json_param(&chat_variants)?;
        conn.prepare_cached(OLDEST_MESSAGE_IN_CHAT_SQL)?
            .query_row([&chat_json], map_message_row)
            .optional()
            .map_err(AppError::from)
    }
}

fn resolve_context_target(
    conn: &Connection,
    message_id: &str,
    chat_jid: Option<&str>,
    allowed_chats: Option<&HashSet<String>>,
    include_locked: bool,
) -> AppResult<MessageRecord> {
    let chat_json = match chat_jid.map(str::trim).filter(|s| !s.is_empty()) {
        Some(cj) => {
            let variants = expand_single_jid(conn, cj)?;
            if variants.is_empty() {
                return Err(AppError::NotFound(format!(
                    "message '{message_id}' not found"
                )));
            }
            Some(encode_json_param(&variants)?)
        }
        None => None,
    };

    let allowed_json = match allowed_chats {
        Some(allowed) => {
            let expanded = expand_allowed_jids(conn, allowed)?;
            if expanded.is_empty() {
                return Err(AppError::Validation(format!(
                    "message '{message_id}' is not in the configured --allow-chats allowlist"
                )));
            }
            Some(encode_json_param(&expanded)?)
        }
        None => None,
    };

    conn.prepare_cached(CONTEXT_TARGET_SQL)?
        .query_row(
            params![
                message_id.trim(),
                i64::from(include_locked),
                chat_json,
                allowed_json,
            ],
            map_message_row,
        )
        .optional()?
        .ok_or_else(|| AppError::NotFound(format!("message '{message_id}' not found")))
}

fn fetch_context_neighbors(
    conn: &Connection,
    target: &MessageRecord,
    before: usize,
    after: usize,
) -> AppResult<(Vec<MessageRecord>, Vec<MessageRecord>)> {
    let target_ts = target.timestamp.timestamp();
    let mut before_stmt = conn.prepare_cached(CONTEXT_BEFORE_SQL)?;
    let mut before_msgs: Vec<MessageRecord> = before_stmt
        .query_map(
            params![
                target.chat_jid,
                target_ts,
                target.id,
                before.min(100) as i64,
            ],
            map_message_row,
        )?
        .collect::<Result<Vec<_>, _>>()?;
    before_msgs.reverse();
    drop(before_stmt);

    let mut after_stmt = conn.prepare_cached(CONTEXT_AFTER_SQL)?;
    let after_msgs: Vec<MessageRecord> = after_stmt
        .query_map(
            params![target.chat_jid, target_ts, target.id, after.min(100) as i64,],
            map_message_row,
        )?
        .collect::<Result<Vec<_>, _>>()?;
    Ok((before_msgs, after_msgs))
}

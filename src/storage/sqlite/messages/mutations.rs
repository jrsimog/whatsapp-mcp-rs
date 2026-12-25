//! Point message mutations and reaction reads using cached `json_each`-parameterized SQL.

use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, params};

use crate::domain::models::ReactionRecord;
use crate::error::{AppError, AppResult};
use crate::storage::sqlite::SqliteMessageStore;
use crate::storage::sqlite::types::{encode_json_param, expand_single_jid, ts_to_utc};

const SET_STARRED_SQL: &str = "UPDATE messages SET is_starred = ?1 WHERE id = ?2 AND chat_jid IN (SELECT value FROM json_each(?3))";

const DELETE_MESSAGE_SQL: &str =
    "DELETE FROM messages WHERE id = ?1 AND chat_jid IN (SELECT value FROM json_each(?2))";

const DELETE_REACTION_SQL: &str = r#"
DELETE FROM reactions
WHERE message_id = ?1
    AND chat_jid IN (SELECT value FROM json_each(?2))
    AND sender IN (SELECT value FROM json_each(?3))
"#;

const FIND_MESSAGE_CHAT_SQL: &str = "SELECT chat_jid FROM messages WHERE id = ?1 AND chat_jid IN (SELECT value FROM json_each(?2)) LIMIT 1";

const UPSERT_REACTION_SQL: &str = r#"
INSERT INTO reactions (message_id, chat_jid, sender, emoji, timestamp)
VALUES (?1, ?2, ?3, ?4, ?5)
ON CONFLICT(message_id, chat_jid, sender) DO UPDATE SET
    emoji = excluded.emoji,
    timestamp = excluded.timestamp
"#;

const GET_REACTIONS_SQL: &str = r#"
SELECT COALESCE(lm.pn_jid, r.sender), r.emoji, r.timestamp
FROM reactions r
LEFT JOIN lid_mappings lm ON r.sender = lm.lid
WHERE r.message_id = ?1 AND r.chat_jid IN (SELECT value FROM json_each(?2))
ORDER BY r.timestamp ASC
"#;

const EDIT_MESSAGE_SQL: &str = r#"
UPDATE messages
SET content = ?1, is_edited = 1
WHERE id = ?2 AND chat_jid IN (SELECT value FROM json_each(?3))
"#;

const MARK_DELETED_SQL: &str = r#"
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
WHERE id = ?1 AND chat_jid IN (SELECT value FROM json_each(?2))
"#;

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
        let variants_json = encode_json_param(&variants)?;
        conn.prepare_cached(SET_STARRED_SQL)?.execute(params![
            i64::from(starred),
            message_id.trim(),
            variants_json,
        ])?;
        Ok(())
    }

    pub fn delete_message_local(&self, chat_jid: &str, message_id: &str) -> AppResult<()> {
        let conn = self.write_conn()?;
        let variants = expand_single_jid(&conn, chat_jid)?;
        if variants.is_empty() {
            return Ok(());
        }
        let variants_json = encode_json_param(&variants)?;
        conn.prepare_cached(DELETE_MESSAGE_SQL)?
            .execute(params![message_id.trim(), variants_json])?;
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

        let chat_json = encode_json_param(&chat_variants)?;
        let emoji_trim = emoji.trim();
        let msg_id_trim = message_id.trim();

        if emoji_trim.is_empty() {
            let sender_json = encode_json_param(&sender_variants)?;
            conn.prepare_cached(DELETE_REACTION_SQL)?.execute(params![
                msg_id_trim,
                chat_json,
                sender_json
            ])?;
            return Ok(());
        }

        let canonical_chat: String = conn
            .prepare_cached(FIND_MESSAGE_CHAT_SQL)?
            .query_row(params![msg_id_trim, chat_json], |r| r.get(0))
            .optional()?
            .unwrap_or_else(|| chat_jid.trim().to_string());

        conn.prepare_cached(UPSERT_REACTION_SQL)?.execute(params![
            msg_id_trim,
            canonical_chat,
            sender.trim(),
            emoji_trim,
            timestamp.timestamp(),
        ])?;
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
        let chat_json = encode_json_param(&chat_variants)?;
        let mut stmt = conn.prepare_cached(GET_REACTIONS_SQL)?;
        let rows = stmt.query_map(params![message_id.trim(), chat_json], |row| {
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
        let chat_json = encode_json_param(&chat_variants)?;
        conn.prepare_cached(EDIT_MESSAGE_SQL)?.execute(params![
            new_content,
            message_id.trim(),
            chat_json
        ])?;
        Ok(())
    }

    pub fn mark_message_deleted(&self, chat_jid: &str, message_id: &str) -> AppResult<()> {
        let conn = self.write_conn()?;
        let chat_variants = expand_single_jid(&conn, chat_jid)?;
        if chat_variants.is_empty() {
            return Ok(());
        }
        let chat_json = encode_json_param(&chat_variants)?;
        conn.prepare_cached(MARK_DELETED_SQL)?
            .execute(params![message_id.trim(), chat_json])?;
        Ok(())
    }
}

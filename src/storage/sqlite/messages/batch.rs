//! Transactional single and batch message upserts with optional unread tracking.

use chrono::Utc;
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

use crate::domain::jid::is_group_jid;
use crate::error::AppResult;
use crate::storage::sqlite::SqliteMessageStore;
use crate::storage::sqlite::types::{UpsertMessage, expand_single_jid};

const EXISTS_MESSAGE_SQL: &str = "SELECT 1 FROM messages WHERE id = ?1 AND chat_jid = ?2";

const UPSERT_CHAT_FOR_MSG_SQL: &str = r#"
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
"#;

const INC_UNREAD_SQL: &str = "UPDATE chats SET unread_count = unread_count + 1, is_archived = 0, updated_at = ?2 WHERE jid = ?1";

const CLEAR_UNREAD_SQL: &str =
    "UPDATE chats SET unread_count = 0, marked_as_unread = 0, updated_at = ?2 WHERE jid = ?1";

const UPSERT_MESSAGE_SQL: &str = r#"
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
"#;

impl SqliteMessageStore {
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
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = Utc::now().timestamp();

        for msg in messages {
            upsert_single_message_in_tx(&tx, msg, track_unread, now)?;
        }

        tx.commit()?;
        Ok(())
    }
}

fn upsert_single_message_in_tx(
    tx: &Transaction<'_>,
    msg: &UpsertMessage,
    track_unread: bool,
    now: i64,
) -> AppResult<()> {
    let already_exists = if track_unread {
        tx.prepare_cached(EXISTS_MESSAGE_SQL)?
            .query_row(params![msg.id, msg.chat_jid], |r| r.get::<_, i64>(0))
            .optional()?
            .is_some()
    } else {
        true
    };

    let ts = msg.timestamp.timestamp();
    let is_group = i64::from(is_group_jid(&msg.chat_jid));
    tx.prepare_cached(UPSERT_CHAT_FOR_MSG_SQL)?
        .execute(params![msg.chat_jid, msg.chat_name, is_group, ts, now])?;

    let file_len = msg.file_length.and_then(|v| i64::try_from(v).ok());
    let sticker_audio_json = msg
        .sticker_audio
        .as_ref()
        .and_then(|sa| serde_json::to_string(sa).ok());
    tx.prepare_cached(UPSERT_MESSAGE_SQL)?.execute(params![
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
        update_unread_in_tx(tx, &msg.chat_jid, msg.is_from_me, now)?;
    }
    Ok(())
}

fn update_unread_in_tx(
    tx: &Transaction<'_>,
    chat_jid: &str,
    is_from_me: bool,
    now: i64,
) -> AppResult<()> {
    let variants = expand_single_jid(tx, chat_jid)?;
    let sql = if is_from_me {
        CLEAR_UNREAD_SQL
    } else {
        INC_UNREAD_SQL
    };
    let mut stmt = tx.prepare_cached(sql)?;
    for jid in &variants {
        stmt.execute(params![jid, now])?;
    }
    Ok(())
}

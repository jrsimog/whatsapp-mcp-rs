//! Storage record types, vault DTOs, and compile-time SQL fragments for SQLite queries.

mod helpers;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::domain::models::StickerAudioMeta;

pub(super) use helpers::{
    attach_reactions, collect_locked_chat_jids, encode_json_param, expand_allowed_jids,
    expand_single_jid, map_chat_row, map_message_row, ts_to_utc,
};

/// Stored poll creation metadata (including 32-byte message secret for voting and vote decryption).
#[derive(Debug, Clone)]
pub struct StoredPoll {
    pub message_id: String,
    pub chat_jid: String,
    pub creator_jid: String,
    pub question: String,
    pub options: Vec<String>,
    pub message_secret: Vec<u8>,
    pub selectable_count: u32,
    pub timestamp: DateTime<Utc>,
}

/// Stored encrypted poll vote ready for HKDF/AES-GCM decryption.
#[derive(Debug, Clone)]
pub struct StoredPollVote {
    pub poll_message_id: String,
    pub chat_jid: String,
    pub voter_jid: String,
    pub enc_payload: Vec<u8>,
    pub enc_iv: Vec<u8>,
    pub timestamp: DateTime<Utc>,
}

/// Stored WhatsApp event creation metadata (including 32-byte message secret for RSVPs).
#[derive(Debug, Clone)]
pub struct StoredEvent {
    pub message_id: String,
    pub chat_jid: String,
    pub creator_jid: String,
    pub name: String,
    pub message_secret: Vec<u8>,
    pub timestamp: DateTime<Utc>,
}

/// Partial update for WhatsApp chat state metadata (unread, archived, pinned, muted, locked).
#[derive(Debug, Clone, Default)]
pub struct ChatStatePatch {
    pub unread_count: Option<u32>,
    pub marked_as_unread: Option<bool>,
    pub is_archived: Option<bool>,
    pub is_pinned: Option<bool>,
    pub mute_until: Option<Option<i64>>,
    pub is_locked: Option<bool>,
}

/// Input record for inserting or updating a chat row.
#[derive(Debug, Clone)]
pub struct UpsertChat<'a> {
    pub jid: &'a str,
    pub name: Option<&'a str>,
    pub last_message_time: Option<DateTime<Utc>>,
}

/// Input record for inserting or updating a contact row.
#[derive(Debug, Clone)]
pub struct UpsertContact<'a> {
    pub jid: &'a str,
    pub phone: &'a str,
    pub push_name: Option<&'a str>,
    pub full_name: Option<&'a str>,
}

/// Input record for inserting or updating a message row (also updates FTS5 via triggers).
#[derive(Debug, Clone)]
pub struct UpsertMessage {
    pub id: String,
    pub chat_jid: String,
    pub chat_name: Option<String>,
    pub sender: String,
    pub content: String,
    pub timestamp: DateTime<Utc>,
    pub is_from_me: bool,
    pub media_type: Option<String>,
    pub filename: Option<String>,
    pub mime_type: Option<String>,
    pub quoted_message_id: Option<String>,
    pub is_edited: bool,
    pub is_deleted: bool,
    pub is_forwarded: bool,
    pub direct_path: Option<String>,
    pub media_url: Option<String>,
    pub media_key: Option<Vec<u8>>,
    pub file_sha256: Option<Vec<u8>>,
    pub file_enc_sha256: Option<Vec<u8>>,
    pub file_length: Option<u64>,
    pub sticker_audio: Option<Box<StickerAudioMeta>>,
}

/// Serializable chat row for portable `vault export` / `vault merge`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultChatRow {
    pub jid: String,
    pub name: Option<String>,
    pub is_group: bool,
    pub last_message_time: Option<i64>,
    pub unread_count: i64,
    pub marked_as_unread: bool,
    pub is_archived: bool,
    pub is_pinned: bool,
    pub mute_until: Option<i64>,
    pub is_locked: bool,
}

/// Serializable message row for portable `vault export` / `vault merge`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultMessageRow {
    pub id: String,
    pub chat_jid: String,
    pub sender: String,
    pub content: String,
    pub timestamp: i64,
    pub is_from_me: bool,
    pub media_type: Option<String>,
    pub filename: Option<String>,
    pub mime_type: Option<String>,
    pub quoted_message_id: Option<String>,
    pub is_edited: bool,
    pub is_deleted: bool,
    pub is_forwarded: bool,
    pub is_starred: bool,
}

/// Serializable contact row for portable `vault export` / `vault merge`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultContactRow {
    pub jid: String,
    pub phone: String,
    pub push_name: Option<String>,
    pub full_name: Option<String>,
}

/// Serializable LID-to-PN mapping row for portable `vault export` / `vault merge`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultLidRow {
    pub lid: String,
    pub pn_jid: String,
}

/// Complete portable data snapshot for `vault export` / `vault merge`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VaultPayload {
    pub chats: Vec<VaultChatRow>,
    pub messages: Vec<VaultMessageRow>,
    pub contacts: Vec<VaultContactRow>,
    pub lid_mappings: Vec<VaultLidRow>,
}

/// Compile-time SQL fragment selecting hydrated message rows joined with contact and chat names.
macro_rules! base_message_select {
    () => {
        r#"
SELECT
    m.id,
    m.chat_jid,
    COALESCE(lm_sender.pn_jid, m.sender) AS resolved_sender,
    COALESCE(
        NULLIF(ct.full_name, ''),
        NULLIF(ct_pn.full_name, ''),
        NULLIF(ct.push_name, ''),
        NULLIF(ct_pn.push_name, ''),
        (SELECT COALESCE(NULLIF(ct2.full_name, ''), NULLIF(ct2.push_name, ''))
         FROM lid_mappings lm_s2
         JOIN contacts ct2 ON ct2.jid = lm_s2.lid
         WHERE lm_s2.pn_jid = m.sender
           AND (COALESCE(ct2.full_name, '') <> '' OR COALESCE(ct2.push_name, '') <> '')
         LIMIT 1),
        NULLIF(sc.name, '')
    ) AS sender_name,
    CASE
        WHEN c.is_group = 1 THEN NULLIF(c.name, '')
        ELSE COALESCE(
            NULLIF(c_ct.full_name, ''),
            NULLIF(c_pn_ct.full_name, ''),
            NULLIF(c_ct.push_name, ''),
            NULLIF(c_pn_ct.push_name, ''),
            (SELECT COALESCE(NULLIF(ct3.full_name, ''), NULLIF(ct3.push_name, ''))
             FROM lid_mappings lm_c2
             JOIN contacts ct3 ON ct3.jid = lm_c2.lid
             WHERE lm_c2.pn_jid = m.chat_jid
               AND (COALESCE(ct3.full_name, '') <> '' OR COALESCE(ct3.push_name, '') <> '')
             LIMIT 1),
            NULLIF(c.name, ''),
            NULLIF(c_pn.name, '')
        )
    END AS chat_name,
    m.content,
    m.timestamp,
    m.is_from_me,
    m.media_type,
    m.filename,
    m.mime_type,
    m.quoted_message_id,
    m.is_edited,
    m.is_deleted,
    m.is_forwarded,
    m.is_starred,
    m.direct_path,
    m.media_url,
    m.media_key,
    m.file_sha256,
    m.file_enc_sha256,
    m.file_length,
    m.sticker_audio_json
FROM messages m
LEFT JOIN lid_mappings lm_sender ON m.sender = lm_sender.lid
LEFT JOIN lid_mappings lm_chat ON m.chat_jid = lm_chat.lid
LEFT JOIN chats c ON m.chat_jid = c.jid
LEFT JOIN chats c_pn ON lm_chat.pn_jid = c_pn.jid
LEFT JOIN contacts ct ON m.sender = ct.jid
LEFT JOIN contacts ct_pn ON lm_sender.pn_jid = ct_pn.jid
LEFT JOIN contacts c_ct ON m.chat_jid = c_ct.jid
LEFT JOIN contacts c_pn_ct ON lm_chat.pn_jid = c_pn_ct.jid
LEFT JOIN chats sc ON COALESCE(lm_sender.pn_jid, m.sender) = sc.jid
"#
    };
}

/// Compile-time SQL predicate filtering out locked chats across `LID <-> PN` aliases.
macro_rules! chat_not_locked_predicate {
    () => {
        r#"(
    COALESCE(c.is_locked, 0) = 0
    AND COALESCE(cp.is_locked, 0) = 0
    AND NOT EXISTS (
        SELECT 1
        FROM lid_mappings lm_lk
        JOIN chats c_lk ON c_lk.jid = lm_lk.lid
        WHERE lm_lk.pn_jid = c.jid AND c_lk.is_locked = 1
    )
)"#
    };
}

/// Compile-time SQL predicate filtering out messages in locked chats across `LID <-> PN` aliases.
macro_rules! msg_not_locked_predicate {
    () => {
        r#"(
    COALESCE(c.is_locked, 0) = 0
    AND COALESCE(c_pn.is_locked, 0) = 0
    AND NOT EXISTS (
        SELECT 1
        FROM lid_mappings lm_lk
        JOIN chats c_lk ON c_lk.jid = lm_lk.lid
        WHERE lm_lk.pn_jid = m.chat_jid AND c_lk.is_locked = 1
    )
)"#
    };
}

pub(super) use {base_message_select, chat_not_locked_predicate, msg_not_locked_predicate};

pub(super) const CHAT_DISPLAY_NAME_EXPR: &str = r#"
CASE
    WHEN c.is_group = 1 THEN NULLIF(c.name, '')
    ELSE COALESCE(
        NULLIF(ct_direct.full_name, ''),
        NULLIF(ct.full_name, ''),
        NULLIF(ct_direct.push_name, ''),
        NULLIF(ct.push_name, ''),
        (SELECT COALESCE(NULLIF(ct2.full_name, ''), NULLIF(ct2.push_name, ''))
         FROM lid_mappings lm2
         JOIN contacts ct2 ON ct2.jid = lm2.lid
         WHERE lm2.pn_jid = c.jid
           AND (COALESCE(ct2.full_name, '') <> '' OR COALESCE(ct2.push_name, '') <> '')
         LIMIT 1),
        NULLIF(c.name, ''),
        NULLIF(cp.name, '')
    )
END
"#;

pub(super) const CHAT_STATE_SELECT_COLS: &str =
    "c.unread_count, c.marked_as_unread, c.is_archived, c.is_pinned, c.mute_until, c.is_locked";

pub(super) const CHAT_NOT_LOCKED_PREDICATE: &str = chat_not_locked_predicate!();

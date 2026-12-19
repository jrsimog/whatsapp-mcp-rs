use std::collections::{BTreeSet, HashMap, HashSet};

use chrono::{DateTime, TimeZone, Utc};
use rusqlite::{Connection, Row, params, params_from_iter};
use serde::{Deserialize, Serialize};

use crate::domain::jid::normalize_recipient;
use crate::domain::models::{ChatSummary, MessageRecord, ReactionRecord};
use crate::error::AppResult;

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

pub(super) const BASE_MESSAGE_SELECT: &str = r#"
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
    m.file_length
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
"#;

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

pub(super) const CHAT_NOT_LOCKED_PREDICATE: &str = r#"(
    COALESCE(c.is_locked, 0) = 0
    AND COALESCE(cp.is_locked, 0) = 0
    AND NOT EXISTS (
        SELECT 1
        FROM lid_mappings lm_lk
        JOIN chats c_lk ON c_lk.jid = lm_lk.lid
        WHERE lm_lk.pn_jid = c.jid AND c_lk.is_locked = 1
    )
)"#;

pub(super) const MSG_NOT_LOCKED_PREDICATE: &str = r#"(
    COALESCE(c.is_locked, 0) = 0
    AND COALESCE(c_pn.is_locked, 0) = 0
    AND NOT EXISTS (
        SELECT 1
        FROM lid_mappings lm_lk
        JOIN chats c_lk ON c_lk.jid = lm_lk.lid
        WHERE lm_lk.pn_jid = m.chat_jid AND c_lk.is_locked = 1
    )
)"#;

pub(super) fn collect_locked_chat_jids(conn: &Connection) -> AppResult<Vec<String>> {
    let mut stmt = conn.prepare_cached("SELECT jid FROM chats WHERE COALESCE(is_locked, 0) = 1")?;
    let locked: HashSet<String> = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<HashSet<_>, _>>()?;
    if locked.is_empty() {
        return Ok(Vec::new());
    }
    expand_allowed_jids(conn, &locked)
}

pub(super) fn expand_single_jid(conn: &Connection, raw_jid: &str) -> AppResult<Vec<String>> {
    let trimmed = raw_jid.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let mut set = HashSet::with_capacity(1);
    set.insert(trimmed.to_string());
    expand_allowed_jids(conn, &set)
}

pub(super) fn expand_allowed_jids(
    conn: &Connection,
    allowed: &HashSet<String>,
) -> AppResult<Vec<String>> {
    if allowed.is_empty() {
        return Ok(Vec::new());
    }

    let mut expanded = BTreeSet::new();
    for raw in allowed {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            expanded.insert(trimmed.to_string());
            if let Ok(norm) = normalize_recipient(trimmed) {
                expanded.insert(norm);
            }
        }
    }
    if expanded.is_empty() {
        return Ok(Vec::new());
    }

    let seeds: Vec<String> = expanded.iter().cloned().collect();
    let placeholders = vec!["?"; seeds.len()].join(", ");

    let sql_lid = format!("SELECT lid FROM lid_mappings WHERE pn_jid IN ({placeholders})");
    {
        let mut stmt = conn.prepare(&sql_lid)?;
        let rows = stmt.query_map(params_from_iter(seeds.iter()), |r| r.get::<_, String>(0))?;
        for lid in rows {
            let lid = lid?;
            if !lid.trim().is_empty() {
                expanded.insert(lid);
            }
        }
    }

    let sql_pn = format!("SELECT pn_jid FROM lid_mappings WHERE lid IN ({placeholders})");
    {
        let mut stmt = conn.prepare(&sql_pn)?;
        let rows = stmt.query_map(params_from_iter(seeds.iter()), |r| r.get::<_, String>(0))?;
        for pn in rows {
            let pn = pn?;
            if !pn.trim().is_empty() {
                expanded.insert(pn);
            }
        }
    }

    Ok(expanded.into_iter().collect())
}

pub(super) fn attach_reactions(conn: &Connection, records: &mut [MessageRecord]) -> AppResult<()> {
    if records.is_empty() {
        return Ok(());
    }
    let mut stmt = conn.prepare_cached(
        r#"
        SELECT COALESCE(lm.pn_jid, r.sender), r.emoji, r.timestamp
        FROM reactions r
        LEFT JOIN lid_mappings lm ON r.sender = lm.lid
        WHERE r.chat_jid = ?1 AND r.message_id = ?2
        ORDER BY r.timestamp ASC
        "#,
    )?;

    let mut cache: HashMap<(String, String), Vec<ReactionRecord>> = HashMap::new();
    for rec in records.iter_mut() {
        let key = (rec.chat_jid.clone(), rec.id.clone());
        if let Some(existing) = cache.get(&key) {
            rec.reactions = existing.clone();
            continue;
        }
        let list: Vec<ReactionRecord> = stmt
            .query_map(params![rec.chat_jid, rec.id], |row| {
                let ts: i64 = row.get(2)?;
                Ok(ReactionRecord {
                    sender: row.get(0)?,
                    emoji: row.get(1)?,
                    timestamp: ts_to_utc(ts),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        cache.insert(key, list.clone());
        rec.reactions = list;
    }
    Ok(())
}

/// Safely quotes search tokens for SQLite FTS5 (`"term1" "term2"`).
/// Returns `None` if the query has no alphanumeric characters (fallback to `LIKE`).
pub(super) fn build_fts_query(raw: &str) -> Option<String> {
    let tokens: Vec<String> = raw
        .split_whitespace()
        .filter(|t| t.chars().any(|c| c.is_alphanumeric()))
        .map(|t| {
            let escaped = t.replace('"', "\"\"");
            format!("\"{escaped}\"")
        })
        .collect();

    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" "))
    }
}

pub(super) fn ts_to_utc(secs: i64) -> DateTime<Utc> {
    Utc.timestamp_opt(secs, 0).single().unwrap_or_else(Utc::now)
}

pub(super) fn map_message_row(row: &Row<'_>) -> rusqlite::Result<MessageRecord> {
    let ts_secs: i64 = row.get(6)?;
    let is_from_me: i64 = row.get(7)?;
    let is_edited: i64 = row.get(12)?;
    let is_deleted: i64 = row.get(13)?;
    let is_forwarded: i64 = row.get(14)?;
    let is_starred: i64 = row.get(15)?;
    let file_length: Option<i64> = row.get(21)?;

    Ok(MessageRecord {
        id: row.get(0)?,
        chat_jid: row.get(1)?,
        sender: row.get(2)?,
        sender_name: row.get(3)?,
        chat_name: row.get(4)?,
        content: row.get(5)?,
        timestamp: ts_to_utc(ts_secs),
        is_from_me: is_from_me != 0,
        media_type: row.get(8)?,
        filename: row.get(9)?,
        mime_type: row.get(10)?,
        quoted_message_id: row.get(11)?,
        is_edited: is_edited != 0,
        is_deleted: is_deleted != 0,
        is_forwarded: is_forwarded != 0,
        is_starred: is_starred != 0,
        reactions: Vec::new(),
        direct_path: row.get(16)?,
        media_url: row.get(17)?,
        media_key: row.get(18)?,
        file_sha256: row.get(19)?,
        file_enc_sha256: row.get(20)?,
        file_length: file_length.and_then(|v| u64::try_from(v).ok()),
    })
}

pub(super) fn map_chat_row(row: &Row<'_>) -> rusqlite::Result<ChatSummary> {
    let is_group: i64 = row.get(2)?;
    let last_is_from_me: Option<i64> = row.get(5)?;
    let last_ts: Option<i64> = row.get(6)?;
    let unread_count: i64 = row.get(7)?;
    let marked_as_unread: i64 = row.get(8)?;
    let is_archived: i64 = row.get(9)?;
    let is_pinned: i64 = row.get(10)?;
    let mute_until: Option<i64> = row.get(11)?;
    let is_locked: i64 = row.get(12)?;

    Ok(ChatSummary {
        jid: row.get(0)?,
        name: row.get(1)?,
        is_group: is_group != 0,
        last_message: row.get(3)?,
        last_sender: row.get(4)?,
        last_is_from_me: last_is_from_me.map(|v| v != 0),
        last_message_time: last_ts.map(ts_to_utc),
        unread_count: u32::try_from(unread_count.max(0)).unwrap_or(0),
        marked_as_unread: marked_as_unread != 0,
        is_archived: is_archived != 0,
        is_pinned: is_pinned != 0,
        mute_until: mute_until.filter(|&v| v > 0).map(ts_to_utc),
        is_locked: is_locked != 0,
    })
}

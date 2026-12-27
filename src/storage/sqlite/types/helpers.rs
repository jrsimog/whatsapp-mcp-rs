//! Shared SQLite JID expansion, reaction hydration, timestamp conversion, and row mappers.

use std::collections::{BTreeSet, HashMap, HashSet};

use chrono::{DateTime, TimeZone, Utc};
use rusqlite::{Connection, Row, params};
use serde::Serialize;

use crate::domain::jid::normalize_recipient;
use crate::domain::models::{ChatSummary, MessageRecord, ReactionRecord, StickerAudioMeta};
use crate::error::{AppError, AppResult};

const SELECT_LOCKED_CHATS_SQL: &str = "SELECT jid FROM chats WHERE COALESCE(is_locked, 0) = 1";
const SELECT_LIDS_BY_PN_JSON_SQL: &str =
    "SELECT lid FROM lid_mappings WHERE pn_jid IN (SELECT value FROM json_each(?1))";
const SELECT_PNS_BY_LID_JSON_SQL: &str =
    "SELECT pn_jid FROM lid_mappings WHERE lid IN (SELECT value FROM json_each(?1))";
const SELECT_REACTIONS_SQL: &str = r#"
SELECT COALESCE(lm.pn_jid, r.sender), r.emoji, r.timestamp
FROM reactions r
LEFT JOIN lid_mappings lm ON r.sender = lm.lid
WHERE r.chat_jid = ?1 AND r.message_id = ?2
ORDER BY r.timestamp ASC
"#;

/// Serializes a parameter collection into JSON for binding with SQLite `json_each(?N)`.
pub(in crate::storage::sqlite) fn encode_json_param<T: Serialize + ?Sized>(
    items: &T,
) -> AppResult<String> {
    serde_json::to_string(items)
        .map_err(|e| AppError::Storage(format!("failed serializing sql parameter list: {e}")))
}

/// Collects all locked chat JIDs expanded across `LID <-> PN` mappings.
pub(in crate::storage::sqlite) fn collect_locked_chat_jids(
    conn: &Connection,
) -> AppResult<Vec<String>> {
    let mut stmt = conn.prepare_cached(SELECT_LOCKED_CHATS_SQL)?;
    let locked: HashSet<String> = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<HashSet<_>, _>>()?;
    if locked.is_empty() {
        return Ok(Vec::new());
    }
    expand_allowed_jids(conn, &locked)
}

/// Expands a single JID or phone into all normalized and `LID <-> PN` equivalent JIDs.
pub(in crate::storage::sqlite) fn expand_single_jid(
    conn: &Connection,
    raw_jid: &str,
) -> AppResult<Vec<String>> {
    let trimmed = raw_jid.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let mut set = HashSet::with_capacity(1);
    set.insert(trimmed.to_string());
    expand_allowed_jids(conn, &set)
}

/// Expands a set of JIDs across normalized phone forms and `LID <-> PN` mappings via `json_each`.
pub(in crate::storage::sqlite) fn expand_allowed_jids(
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
    let seeds_json = encode_json_param(&seeds)?;

    {
        let mut stmt = conn.prepare_cached(SELECT_LIDS_BY_PN_JSON_SQL)?;
        let rows = stmt.query_map([&seeds_json], |r| r.get::<_, String>(0))?;
        for lid in rows {
            let lid = lid?;
            if !lid.trim().is_empty() {
                expanded.insert(lid);
            }
        }
    }

    {
        let mut stmt = conn.prepare_cached(SELECT_PNS_BY_LID_JSON_SQL)?;
        let rows = stmt.query_map([&seeds_json], |r| r.get::<_, String>(0))?;
        for pn in rows {
            let pn = pn?;
            if !pn.trim().is_empty() {
                expanded.insert(pn);
            }
        }
    }

    Ok(expanded.into_iter().collect())
}

/// Populates `reactions` for each message record using a cached per-batch lookup map.
pub(in crate::storage::sqlite) fn attach_reactions(
    conn: &Connection,
    records: &mut [MessageRecord],
) -> AppResult<()> {
    if records.is_empty() {
        return Ok(());
    }
    let mut stmt = conn.prepare_cached(SELECT_REACTIONS_SQL)?;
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

/// Converts Unix seconds into a UTC timestamp, falling back to `Utc::now()` if out of range.
pub(in crate::storage::sqlite) fn ts_to_utc(secs: i64) -> DateTime<Utc> {
    Utc.timestamp_opt(secs, 0).single().unwrap_or_else(Utc::now)
}

/// Maps a row from `BASE_MESSAGE_SELECT` into a [`MessageRecord`].
pub(in crate::storage::sqlite) fn map_message_row(
    row: &Row<'_>,
) -> rusqlite::Result<MessageRecord> {
    let ts_secs: i64 = row.get(6)?;
    let is_from_me: i64 = row.get(7)?;
    let is_edited: i64 = row.get(12)?;
    let is_deleted: i64 = row.get(13)?;
    let is_forwarded: i64 = row.get(14)?;
    let is_starred: i64 = row.get(15)?;
    let file_length: Option<i64> = row.get(21)?;
    let sticker_audio_raw: Option<String> = row.get(22)?;
    let sticker_audio = sticker_audio_raw
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .and_then(|s| serde_json::from_str::<StickerAudioMeta>(s).ok())
        .map(Box::new);
    let has_sticker_audio = sticker_audio.is_some();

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
        has_sticker_audio,
        reactions: Vec::new(),
        direct_path: row.get(16)?,
        media_url: row.get(17)?,
        media_key: row.get(18)?,
        file_sha256: row.get(19)?,
        file_enc_sha256: row.get(20)?,
        file_length: file_length.and_then(|v| u64::try_from(v).ok()),
        sticker_audio,
    })
}

/// Maps a chat list query row into a [`ChatSummary`].
pub(in crate::storage::sqlite) fn map_chat_row(row: &Row<'_>) -> rusqlite::Result<ChatSummary> {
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

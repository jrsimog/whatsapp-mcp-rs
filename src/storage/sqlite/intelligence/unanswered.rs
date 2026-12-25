//! Unanswered-thread triage backed by a single parameterized SQLite WAL query.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use rusqlite::{Row, params};

use crate::domain::models::UnansweredChatSummary;
use crate::error::AppResult;
use crate::storage::sqlite::SqliteMessageStore;
use crate::storage::sqlite::types::{
    chat_not_locked_predicate, encode_json_param, expand_allowed_jids, ts_to_utc,
};

const LIST_UNANSWERED_SQL: &str = concat!(
    r#"
SELECT
    COALESCE(lm_c.pn_jid, c.jid) AS resolved_jid,
    COALESCE(
        NULLIF(c.name, ''),
        NULLIF(ct_c.full_name, ''),
        NULLIF(ct_cpn.full_name, ''),
        NULLIF(ct_c.push_name, ''),
        ct_cpn.push_name
    ) AS display_name,
    c.is_group,
    COALESCE(c.unread_count, 0),
    m.timestamp,
    COALESCE(lm_s.pn_jid, m.sender) AS last_sender,
    COALESCE(
        NULLIF(ct_s.full_name, ''),
        NULLIF(ct_spn.full_name, ''),
        NULLIF(ct_s.push_name, ''),
        ct_spn.push_name
    ) AS sender_name,
    m.content,
    m.media_type,
    m.is_from_me
FROM chats c
JOIN messages m ON m.chat_jid = c.jid
    AND COALESCE(m.is_deleted, 0) = 0
    AND m.rowid = (
        SELECT m2.rowid
        FROM messages m2
        WHERE m2.chat_jid = c.jid AND COALESCE(m2.is_deleted, 0) = 0
        ORDER BY m2.timestamp DESC, m2.rowid DESC
        LIMIT 1
    )
LEFT JOIN lid_mappings lm_c ON c.jid = lm_c.lid
LEFT JOIN chats cp ON lm_c.pn_jid = cp.jid
LEFT JOIN contacts ct_c ON c.jid = ct_c.jid
LEFT JOIN contacts ct_cpn ON lm_c.pn_jid = ct_cpn.jid
LEFT JOIN lid_mappings lm_s ON m.sender = lm_s.lid
LEFT JOIN contacts ct_s ON m.sender = ct_s.jid
LEFT JOIN contacts ct_spn ON lm_s.pn_jid = ct_spn.jid
WHERE c.jid != 'status@broadcast'
    AND c.jid NOT LIKE '%@newsletter'
    AND (?1 = 0 OR c.is_group = 0)
    AND (?2 = 1 OR COALESCE(c.is_archived, 0) = 0)
    AND (?3 = 1 OR "#,
    chat_not_locked_predicate!(),
    r#")
    AND (?4 IS NULL OR c.jid IN (SELECT value FROM json_each(?4)))
ORDER BY m.timestamp ASC
"#
);

struct RawUnansweredRow {
    jid: String,
    name: Option<String>,
    is_group: bool,
    unread_count: u32,
    ts: i64,
    last_sender: String,
    last_sender_name: Option<String>,
    content: String,
    media_type: Option<String>,
    is_from_me: bool,
}

impl SqliteMessageStore {
    /// Lists active threads where the latest non-deleted message was received from another party (`is_from_me = 0`),
    /// ordered by longest wait duration (`waiting_minutes` descending).
    pub fn list_unanswered_chats(
        &self,
        min_wait_minutes: i64,
        direct_only: bool,
        include_archived: bool,
        limit: usize,
        allowed_chats: Option<&HashSet<String>>,
        include_locked: bool,
    ) -> AppResult<Vec<UnansweredChatSummary>> {
        let conn = self.read_conn()?;
        let allowed_json = match allowed_chats {
            Some(allowed) => {
                let expanded = expand_allowed_jids(&conn, allowed)?;
                if expanded.is_empty() {
                    return Ok(Vec::new());
                }
                Some(encode_json_param(&expanded)?)
            }
            None => None,
        };

        let mut stmt = conn.prepare_cached(LIST_UNANSWERED_SQL)?;
        let rows = stmt.query_map(
            params![
                i64::from(direct_only),
                i64::from(include_archived),
                i64::from(include_locked),
                allowed_json,
            ],
            map_unanswered_row,
        )?;

        let now = Utc::now();
        let min_wait = min_wait_minutes.max(0);
        let mut by_canonical: HashMap<String, (i64, Option<UnansweredChatSummary>)> =
            HashMap::new();
        for item in rows {
            merge_unanswered_candidate(item?, now, min_wait, &mut by_canonical);
        }

        let mut items: Vec<UnansweredChatSummary> = by_canonical
            .into_values()
            .filter_map(|(_, opt)| opt)
            .collect();
        items.sort_by(|a, b| {
            b.waiting_minutes
                .cmp(&a.waiting_minutes)
                .then_with(|| b.unread_count.cmp(&a.unread_count))
        });
        items.truncate(limit.clamp(1, 200));
        Ok(items)
    }
}

fn map_unanswered_row(row: &Row<'_>) -> rusqlite::Result<RawUnansweredRow> {
    let is_group_raw: i64 = row.get(2)?;
    let unread_raw: i64 = row.get(3)?;
    let is_from_me_raw: i64 = row.get(9)?;
    Ok(RawUnansweredRow {
        jid: row.get(0)?,
        name: row.get(1)?,
        is_group: is_group_raw != 0,
        unread_count: u32::try_from(unread_raw.max(0)).unwrap_or(0),
        ts: row.get(4)?,
        last_sender: row.get(5)?,
        last_sender_name: row.get(6)?,
        content: row.get(7)?,
        media_type: row.get(8)?,
        is_from_me: is_from_me_raw != 0,
    })
}

fn merge_unanswered_candidate(
    row: RawUnansweredRow,
    now: DateTime<Utc>,
    min_wait: i64,
    by_canonical: &mut HashMap<String, (i64, Option<UnansweredChatSummary>)>,
) {
    let should_replace = by_canonical
        .get(&row.jid)
        .is_none_or(|(prev_ts, _)| row.ts >= *prev_ts);
    if !should_replace {
        return;
    }

    let inbound_dt = ts_to_utc(row.ts);
    let wait_mins = (now - inbound_dt).num_minutes().max(0);
    if row.is_from_me || wait_mins < min_wait {
        by_canonical.insert(row.jid, (row.ts, None));
        return;
    }

    let preview = if !row.content.trim().is_empty() {
        row.content
    } else if let Some(mt) = row.media_type {
        format!("[{mt}]")
    } else {
        String::new()
    };

    by_canonical.insert(
        row.jid.clone(),
        (
            row.ts,
            Some(UnansweredChatSummary {
                chat_jid: row.jid,
                chat_name: row.name,
                is_group: row.is_group,
                last_inbound_at: inbound_dt,
                waiting_minutes: wait_mins,
                unread_count: row.unread_count,
                last_sender: row.last_sender,
                last_sender_name: row.last_sender_name,
                last_message: preview,
            }),
        ),
    );
}

//! Per-chat analytics aggregation (`O(1)` reply latency accumulator) and transcript export.

use std::collections::HashMap;

use chrono::{DateTime, Duration, Timelike, Utc};
use rusqlite::{Row, params};

use crate::domain::models::{ChatAnalytics, MediaTypeCount, MessageRecord, ParticipantActivity};
use crate::error::{AppError, AppResult};
use crate::storage::sqlite::SqliteMessageStore;
use crate::storage::sqlite::types::{
    attach_reactions, base_message_select, encode_json_param, expand_single_jid, map_message_row,
    msg_not_locked_predicate, ts_to_utc,
};

const CHAT_ANALYTICS_SQL: &str = concat!(
    r#"
SELECT
    m.timestamp,
    m.is_from_me,
    m.media_type,
    COALESCE(m.is_starred, 0),
    COALESCE(lm_s.pn_jid, m.sender) AS resolved_sender,
    COALESCE(
        NULLIF(ct_s.full_name, ''),
        NULLIF(ct_spn.full_name, ''),
        NULLIF(ct_s.push_name, ''),
        ct_spn.push_name
    ) AS sender_name
FROM messages m
LEFT JOIN lid_mappings lm_chat ON m.chat_jid = lm_chat.lid
LEFT JOIN chats c ON m.chat_jid = c.jid
LEFT JOIN chats c_pn ON lm_chat.pn_jid = c_pn.jid
LEFT JOIN lid_mappings lm_s ON m.sender = lm_s.lid
LEFT JOIN contacts ct_s ON m.sender = ct_s.jid
LEFT JOIN contacts ct_spn ON lm_s.pn_jid = ct_spn.jid
WHERE m.chat_jid IN (SELECT value FROM json_each(?1))
    AND COALESCE(m.is_deleted, 0) = 0
    AND (?2 IS NULL OR m.timestamp >= ?2)
    AND (?3 = 1 OR "#,
    msg_not_locked_predicate!(),
    r#")
ORDER BY m.timestamp ASC
"#
);

const EXPORT_CHAT_MESSAGES_SQL: &str = concat!(
    base_message_select!(),
    " WHERE m.chat_jid IN (SELECT value FROM json_each(?1))",
    " AND COALESCE(m.is_deleted, 0) = 0",
    " AND (?2 IS NULL OR m.timestamp > ?2)",
    " AND (?3 IS NULL OR m.timestamp < ?3)",
    " AND (?4 = 1 OR ",
    msg_not_locked_predicate!(),
    ") ORDER BY m.timestamp ASC, m.rowid ASC LIMIT ?5"
);

const MAX_REPLY_WINDOW_SECS: i64 = 86_400;

struct AnalyticsRow {
    ts: i64,
    from_me: bool,
    media_type: Option<String>,
    starred: bool,
    sender: String,
    sender_name: Option<String>,
}

#[derive(Default)]
struct AnalyticsAccumulator {
    total_messages: u64,
    inbound_messages: u64,
    outbound_messages: u64,
    media_messages: u64,
    starred_messages: u64,
    first_ts: Option<i64>,
    last_ts: Option<i64>,
    hour_counts: [u64; 24],
    media_counts: HashMap<String, u64>,
    participant_counts: HashMap<String, (Option<String>, u64)>,
    pending_inbound_ts: Option<i64>,
    sum_reply_secs: i64,
    reply_count: u64,
}

impl AnalyticsAccumulator {
    fn record(&mut self, row: AnalyticsRow) {
        self.total_messages = self.total_messages.saturating_add(1);
        self.first_ts = Some(self.first_ts.map_or(row.ts, |prev| prev.min(row.ts)));
        self.last_ts = Some(self.last_ts.map_or(row.ts, |prev| prev.max(row.ts)));

        let hour_idx = (ts_to_utc(row.ts).hour() as usize).min(23);
        self.hour_counts[hour_idx] = self.hour_counts[hour_idx].saturating_add(1);

        if row.starred {
            self.starred_messages = self.starred_messages.saturating_add(1);
        }
        if let Some(mt) = row.media_type.filter(|s| !s.trim().is_empty()) {
            self.media_messages = self.media_messages.saturating_add(1);
            *self.media_counts.entry(mt).or_insert(0) += 1;
        }

        if row.from_me {
            self.outbound_messages = self.outbound_messages.saturating_add(1);
            if let Some(in_ts) = self.pending_inbound_ts.take() {
                let delta = row.ts.saturating_sub(in_ts);
                if (0..=MAX_REPLY_WINDOW_SECS).contains(&delta) {
                    self.sum_reply_secs = self.sum_reply_secs.saturating_add(delta);
                    self.reply_count = self.reply_count.saturating_add(1);
                }
            }
        } else {
            self.inbound_messages = self.inbound_messages.saturating_add(1);
            if self.pending_inbound_ts.is_none() {
                self.pending_inbound_ts = Some(row.ts);
            }
        }

        let entry = self
            .participant_counts
            .entry(row.sender)
            .or_insert((None, 0u64));
        if entry.0.is_none() && row.sender_name.is_some() {
            entry.0 = row.sender_name;
        }
        entry.1 = entry.1.saturating_add(1);
    }

    fn finish(self, chat_jid: String, chat_name: Option<String>) -> ChatAnalytics {
        let avg_owner_reply_seconds = if self.reply_count == 0 {
            None
        } else {
            Some((self.sum_reply_secs as f64 / self.reply_count as f64 * 10.0).round() / 10.0)
        };

        let mut ranked_hours: Vec<(usize, u64)> = self
            .hour_counts
            .into_iter()
            .enumerate()
            .filter(|(_, c)| *c > 0)
            .collect();
        ranked_hours.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let peak_hours_utc = ranked_hours
            .into_iter()
            .take(3)
            .map(|(h, _)| h as u8)
            .collect();

        let mut top_participants: Vec<ParticipantActivity> = self
            .participant_counts
            .into_iter()
            .map(
                |(sender_jid, (sender_name, message_count))| ParticipantActivity {
                    sender_jid,
                    sender_name,
                    message_count,
                },
            )
            .collect();
        top_participants.sort_by(|a, b| {
            b.message_count
                .cmp(&a.message_count)
                .then_with(|| a.sender_jid.cmp(&b.sender_jid))
        });
        top_participants.truncate(10);

        let mut media_breakdown: Vec<MediaTypeCount> = self
            .media_counts
            .into_iter()
            .map(|(media_type, count)| MediaTypeCount { media_type, count })
            .collect();
        media_breakdown.sort_by(|a, b| {
            b.count
                .cmp(&a.count)
                .then_with(|| a.media_type.cmp(&b.media_type))
        });

        ChatAnalytics {
            chat_jid,
            chat_name,
            total_messages: self.total_messages,
            inbound_messages: self.inbound_messages,
            outbound_messages: self.outbound_messages,
            media_messages: self.media_messages,
            starred_messages: self.starred_messages,
            first_message_at: self.first_ts.map(ts_to_utc),
            last_message_at: self.last_ts.map(ts_to_utc),
            avg_owner_reply_seconds,
            peak_hours_utc,
            top_participants,
            media_breakdown,
        }
    }
}

const VISIBLE_CHAT_EXISTS_SQL: &str = r#"
SELECT EXISTS(
    SELECT 1 FROM chats
    WHERE jid IN (SELECT value FROM json_each(?1))
      AND (?2 = 1 OR COALESCE(is_locked, 0) = 0)
    UNION ALL
    SELECT 1 FROM messages m
    LEFT JOIN chats c ON c.jid = m.chat_jid
    WHERE m.chat_jid IN (SELECT value FROM json_each(?1))
      AND (?2 = 1 OR COALESCE(c.is_locked, 0) = 0)
)
"#;

fn ensure_visible_chat_exists(
    conn: &rusqlite::Connection,
    variants_json: &str,
    include_locked: bool,
    chat_jid: &str,
) -> AppResult<()> {
    let exists: i64 = conn
        .prepare_cached(VISIBLE_CHAT_EXISTS_SQL)?
        .query_row(params![variants_json, i64::from(include_locked)], |r| {
            r.get(0)
        })?;
    if exists == 0 {
        return Err(AppError::NotFound(format!("chat '{chat_jid}' not found")));
    }
    Ok(())
}

impl SqliteMessageStore {
    /// Computes local message volume, participant distribution, media breakdown, peak UTC hours,
    /// and average owner reply latency for `chat_jid`.
    pub fn get_chat_analytics(
        &self,
        chat_jid: &str,
        days: Option<u32>,
        include_locked: bool,
    ) -> AppResult<ChatAnalytics> {
        if !include_locked && self.is_chat_locked(chat_jid)? {
            return Err(AppError::NotFound(format!("chat '{chat_jid}' not found")));
        }
        let chat_name = self.resolve_display_name(chat_jid, include_locked);
        let conn = self.read_conn()?;
        let variants = expand_single_jid(&conn, chat_jid)?;
        if variants.is_empty() {
            return Err(AppError::NotFound(format!("chat '{chat_jid}' not found")));
        }

        let variants_json = encode_json_param(&variants)?;
        ensure_visible_chat_exists(&conn, &variants_json, include_locked, chat_jid)?;
        let cutoff = match days.filter(|&d| d > 0) {
            Some(d) => {
                let delta = Duration::try_days(i64::from(d)).ok_or_else(|| {
                    AppError::Validation(format!("days window '{d}' is out of supported range"))
                })?;
                let ts = Utc::now().checked_sub_signed(delta).ok_or_else(|| {
                    AppError::Validation(format!("days window '{d}' is out of supported range"))
                })?;
                Some(ts.timestamp())
            }
            None => None,
        };

        let mut stmt = conn.prepare_cached(CHAT_ANALYTICS_SQL)?;
        let rows = stmt.query_map(
            params![variants_json, cutoff, i64::from(include_locked)],
            map_analytics_row,
        )?;
        let mut acc = AnalyticsAccumulator::default();
        for item in rows {
            acc.record(item?);
        }
        Ok(acc.finish(chat_jid.trim().to_string(), chat_name))
    }

    /// Loads chronological messages for `chat_jid` (oldest first, up to `max_messages`) for transcript export.
    pub fn export_chat_messages(
        &self,
        chat_jid: &str,
        after: Option<DateTime<Utc>>,
        before: Option<DateTime<Utc>>,
        max_messages: usize,
        include_locked: bool,
    ) -> AppResult<(Option<String>, Vec<MessageRecord>, bool)> {
        if !include_locked && self.is_chat_locked(chat_jid)? {
            return Err(AppError::NotFound(format!("chat '{chat_jid}' not found")));
        }
        let chat_name = self.resolve_display_name(chat_jid, include_locked);
        let cap = max_messages.clamp(1, 5_000);
        let fetch_limit = cap.saturating_add(1) as i64;

        let conn = self.read_conn()?;
        let variants = expand_single_jid(&conn, chat_jid)?;
        if variants.is_empty() {
            return Err(AppError::NotFound(format!("chat '{chat_jid}' not found")));
        }

        let variants_json = encode_json_param(&variants)?;
        ensure_visible_chat_exists(&conn, &variants_json, include_locked, chat_jid)?;
        let mut stmt = conn.prepare_cached(EXPORT_CHAT_MESSAGES_SQL)?;
        let rows = stmt.query_map(
            params![
                variants_json,
                after.map(|dt| dt.timestamp()),
                before.map(|dt| dt.timestamp()),
                i64::from(include_locked),
                fetch_limit,
            ],
            map_message_row,
        )?;
        let mut msgs = rows.collect::<Result<Vec<_>, _>>()?;
        drop(stmt);

        let truncated = msgs.len() > cap;
        if truncated {
            msgs.truncate(cap);
        }
        attach_reactions(&conn, &mut msgs)?;
        Ok((chat_name, msgs, truncated))
    }
}

fn map_analytics_row(row: &Row<'_>) -> rusqlite::Result<AnalyticsRow> {
    let from_me: i64 = row.get(1)?;
    let starred: i64 = row.get(3)?;
    Ok(AnalyticsRow {
        ts: row.get(0)?,
        from_me: from_me != 0,
        media_type: row.get(2)?,
        starred: starred != 0,
        sender: row.get(4)?,
        sender_name: row.get(5)?,
    })
}

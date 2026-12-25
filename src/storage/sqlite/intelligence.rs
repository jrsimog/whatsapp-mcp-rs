//! Local SQLite WAL conversation intelligence: unanswered triage, per-chat analytics,
//! chronological transcript export, fuzzy accent-insensitive contact matching, and quote lookup.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, Timelike, Utc};
use rusqlite::{OptionalExtension, params_from_iter, types::Value};

use super::SqliteMessageStore;
use super::types::{
    BASE_MESSAGE_SELECT, CHAT_NOT_LOCKED_PREDICATE, MSG_NOT_LOCKED_PREDICATE, attach_reactions,
    expand_allowed_jids, expand_single_jid, map_message_row, ts_to_utc,
};
use crate::domain::models::{
    ChatAnalytics, ContactRecord, MediaTypeCount, MessageRecord, ParticipantActivity,
    UnansweredChatSummary,
};
use crate::error::{AppError, AppResult};
use crate::mcp::server::discovery::normalize_for_search;

impl SqliteMessageStore {
    /// Resolves the best human-readable display name for `raw_jid` while respecting locked-chat visibility.
    pub fn resolve_display_name(&self, raw_jid: &str, include_locked: bool) -> Option<String> {
        if !include_locked && self.is_chat_locked(raw_jid).unwrap_or(false) {
            return None;
        }
        let conn = self.read_conn().ok()?;
        let variants = expand_single_jid(&conn, raw_jid).ok()?;
        if variants.is_empty() {
            return None;
        }
        let ph = vec!["?"; variants.len()].join(", ");
        let contact_sql = format!(
            "SELECT COALESCE(NULLIF(full_name, ''), NULLIF(push_name, '')) AS n \
             FROM contacts WHERE jid IN ({ph}) AND COALESCE(NULLIF(full_name, ''), NULLIF(push_name, '')) IS NOT NULL LIMIT 1"
        );
        let params_vec: Vec<Value> = variants.iter().cloned().map(Value::Text).collect();
        if let Ok(Some(name)) = conn
            .query_row(&contact_sql, params_from_iter(params_vec.clone()), |r| {
                r.get::<_, String>(0)
            })
            .optional()
            && !name.trim().is_empty()
        {
            return Some(name);
        }
        let chat_sql = format!(
            "SELECT name FROM chats WHERE jid IN ({ph}) AND NULLIF(name, '') IS NOT NULL LIMIT 1"
        );
        conn.query_row(&chat_sql, params_from_iter(params_vec), |r| {
            r.get::<_, String>(0)
        })
        .optional()
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty())
    }

    /// Returns all known chat JIDs (and their `LID <-> PN` equivalents) containing `message_id`,
    /// along with whether any matching chat is currently marked locked.
    pub fn find_quoted_message_chats(&self, message_id: &str) -> AppResult<(Vec<String>, bool)> {
        let trimmed = message_id.trim();
        if trimmed.is_empty() {
            return Ok((Vec::new(), false));
        }
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare("SELECT DISTINCT chat_jid FROM messages WHERE id = ?1")?;
        let raw_chats: Vec<String> = stmt
            .query_map([trimmed], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);
        drop(conn);

        let mut expanded = Vec::new();
        let mut any_locked = false;
        for c in raw_chats {
            if self.is_chat_locked(&c).unwrap_or(false) {
                any_locked = true;
            }
            for eq in self.resolve_jid_equivalents(&c) {
                if !expanded.contains(&eq) {
                    expanded.push(eq);
                }
            }
        }
        Ok((expanded, any_locked))
    }

    /// Searches contacts with exact SQLite matching first and falls back to accent-insensitive
    /// multi-token fuzzy matching across visible contacts and direct chats.
    pub fn search_contacts_fuzzy(
        &self,
        query: &str,
        include_locked: bool,
    ) -> AppResult<Vec<ContactRecord>> {
        let exact = self.search_contacts_with_lock(query, include_locked)?;
        let q_trim = query.trim();
        if q_trim.is_empty() || !exact.is_empty() {
            return Ok(exact);
        }

        let norm_q = normalize_for_search(q_trim);
        let tokens: Vec<&str> = norm_q.split_whitespace().collect();
        if tokens.is_empty() {
            return Ok(Vec::new());
        }

        let all_candidates = self.search_contacts_with_lock("", include_locked)?;
        let mut scored: Vec<(u32, ContactRecord)> = Vec::new();
        for rec in all_candidates {
            let hay = normalize_for_search(&format!(
                "{} {} {}",
                rec.name.as_deref().unwrap_or(""),
                rec.phone_number,
                rec.jid
            ));
            let matched = tokens
                .iter()
                .filter(|t| hay.contains(**t) || is_subsequence(t, &hay))
                .count();
            if matched == tokens.len() {
                let exact_tok = tokens.iter().filter(|t| hay.contains(**t)).count() as u32;
                let score = 50 + exact_tok * 25;
                scored.push((score, rec));
            }
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.jid.cmp(&b.1.jid)));
        scored.truncate(25);
        Ok(scored.into_iter().map(|(_, r)| r).collect())
    }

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
        let cap = limit.clamp(1, 200);
        let now = Utc::now();
        let mut wheres = vec![
            "c.jid != 'status@broadcast'".to_string(),
            "c.jid NOT LIKE '%@newsletter'".to_string(),
        ];
        let mut params_vec: Vec<Value> = Vec::new();

        if direct_only {
            wheres.push("c.is_group = 0".to_string());
        }
        if !include_archived {
            wheres.push("COALESCE(c.is_archived, 0) = 0".to_string());
        }
        if !include_locked {
            wheres.push(CHAT_NOT_LOCKED_PREDICATE.to_string());
        }
        if let Some(allowed) = allowed_chats {
            let expanded = expand_allowed_jids(&conn, allowed)?;
            if expanded.is_empty() {
                return Ok(Vec::new());
            }
            let ph = vec!["?"; expanded.len()].join(", ");
            wheres.push(format!("c.jid IN ({ph})"));
            for j in expanded {
                params_vec.push(Value::Text(j));
            }
        }

        let sql = format!(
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
            WHERE {}
            ORDER BY m.timestamp ASC
            "#,
            wheres.join(" AND ")
        );

        let mut stmt = conn.prepare(&sql)?;
        let mut by_canonical: HashMap<String, (i64, Option<UnansweredChatSummary>)> =
            HashMap::new();
        let rows = stmt.query_map(params_from_iter(params_vec), |row| {
            let jid: String = row.get(0)?;
            let name: Option<String> = row.get(1)?;
            let is_group_raw: i64 = row.get(2)?;
            let unread_raw: i64 = row.get(3)?;
            let ts: i64 = row.get(4)?;
            let sender: String = row.get(5)?;
            let sender_name: Option<String> = row.get(6)?;
            let content: String = row.get(7)?;
            let media_type: Option<String> = row.get(8)?;
            let is_from_me_raw: i64 = row.get(9)?;
            Ok((
                jid,
                name,
                is_group_raw != 0,
                u32::try_from(unread_raw.max(0)).unwrap_or(0),
                ts,
                sender,
                sender_name,
                content,
                media_type,
                is_from_me_raw != 0,
            ))
        })?;

        for row in rows {
            let (
                jid,
                name,
                is_group,
                unread_count,
                ts,
                last_sender,
                last_sender_name,
                content,
                media_type,
                is_from_me,
            ) = row?;

            let should_replace = by_canonical
                .get(&jid)
                .is_none_or(|(prev_ts, _)| ts >= *prev_ts);
            if !should_replace {
                continue;
            }
            if is_from_me {
                by_canonical.insert(jid, (ts, None));
                continue;
            }
            let inbound_dt = ts_to_utc(ts);
            let wait_mins = (now - inbound_dt).num_minutes().max(0);
            if wait_mins < min_wait_minutes.max(0) {
                by_canonical.insert(jid, (ts, None));
                continue;
            }
            let preview = if !content.trim().is_empty() {
                content
            } else if let Some(mt) = media_type {
                format!("[{mt}]")
            } else {
                String::new()
            };
            by_canonical.insert(
                jid.clone(),
                (
                    ts,
                    Some(UnansweredChatSummary {
                        chat_jid: jid,
                        chat_name: name,
                        is_group,
                        last_inbound_at: inbound_dt,
                        waiting_minutes: wait_mins,
                        unread_count,
                        last_sender,
                        last_sender_name,
                        last_message: preview,
                    }),
                ),
            );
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
        items.truncate(cap);
        Ok(items)
    }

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

        let ph = vec!["?"; variants.len()].join(", ");
        let mut wheres = vec![
            format!("m.chat_jid IN ({ph})"),
            "COALESCE(m.is_deleted, 0) = 0".to_string(),
        ];
        let mut params_vec: Vec<Value> = variants.into_iter().map(Value::Text).collect();

        if let Some(d) = days.filter(|&d| d > 0) {
            let cutoff = (Utc::now() - Duration::days(i64::from(d))).timestamp();
            wheres.push("m.timestamp >= ?".to_string());
            params_vec.push(Value::Integer(cutoff));
        }
        if !include_locked {
            wheres.push(MSG_NOT_LOCKED_PREDICATE.to_string());
        }

        let sql = format!(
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
            WHERE {}
            ORDER BY m.timestamp ASC
            "#,
            wheres.join(" AND ")
        );

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(params_vec), |row| {
            let ts: i64 = row.get(0)?;
            let from_me: i64 = row.get(1)?;
            let media_type: Option<String> = row.get(2)?;
            let starred: i64 = row.get(3)?;
            let sender: String = row.get(4)?;
            let sender_name: Option<String> = row.get(5)?;
            Ok((
                ts,
                from_me != 0,
                media_type,
                starred != 0,
                sender,
                sender_name,
            ))
        })?;

        let mut total_messages = 0u64;
        let mut inbound_messages = 0u64;
        let mut outbound_messages = 0u64;
        let mut media_messages = 0u64;
        let mut starred_messages = 0u64;
        let mut first_ts: Option<i64> = None;
        let mut last_ts: Option<i64> = None;
        let mut hour_counts = [0u64; 24];
        let mut media_counts: HashMap<String, u64> = HashMap::new();
        let mut participant_counts: HashMap<String, (Option<String>, u64)> = HashMap::new();
        let mut pending_inbound_ts: Option<i64> = None;
        let mut reply_deltas_secs: Vec<f64> = Vec::new();

        for item in rows {
            let (ts, from_me, media_type, starred, sender, sender_name) = item?;
            total_messages = total_messages.saturating_add(1);
            first_ts = Some(first_ts.map_or(ts, |prev| prev.min(ts)));
            last_ts = Some(last_ts.map_or(ts, |prev| prev.max(ts)));

            let dt = ts_to_utc(ts);
            let h = (dt.hour() as usize).min(23);
            hour_counts[h] = hour_counts[h].saturating_add(1);

            if starred {
                starred_messages = starred_messages.saturating_add(1);
            }
            if let Some(mt) = media_type.filter(|s| !s.trim().is_empty()) {
                media_messages = media_messages.saturating_add(1);
                *media_counts.entry(mt).or_insert(0) += 1;
            }

            if from_me {
                outbound_messages = outbound_messages.saturating_add(1);
                if let Some(in_ts) = pending_inbound_ts.take() {
                    let delta = ts.saturating_sub(in_ts);
                    if (0..=86_400).contains(&delta) {
                        reply_deltas_secs.push(delta as f64);
                    }
                }
            } else {
                inbound_messages = inbound_messages.saturating_add(1);
                if pending_inbound_ts.is_none() {
                    pending_inbound_ts = Some(ts);
                }
            }

            let entry = participant_counts.entry(sender).or_insert((None, 0u64));
            if entry.0.is_none() && sender_name.is_some() {
                entry.0 = sender_name;
            }
            entry.1 = entry.1.saturating_add(1);
        }

        let avg_owner_reply_seconds = if reply_deltas_secs.is_empty() {
            None
        } else {
            let sum: f64 = reply_deltas_secs.iter().sum();
            Some((sum / reply_deltas_secs.len() as f64 * 10.0).round() / 10.0)
        };

        let mut ranked_hours: Vec<(usize, u64)> = hour_counts
            .into_iter()
            .enumerate()
            .filter(|(_, c)| *c > 0)
            .collect();
        ranked_hours.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let peak_hours_utc: Vec<u8> = ranked_hours
            .into_iter()
            .take(3)
            .map(|(h, _)| h as u8)
            .collect();

        let mut top_participants: Vec<ParticipantActivity> = participant_counts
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

        let mut media_breakdown: Vec<MediaTypeCount> = media_counts
            .into_iter()
            .map(|(media_type, count)| MediaTypeCount { media_type, count })
            .collect();
        media_breakdown.sort_by(|a, b| {
            b.count
                .cmp(&a.count)
                .then_with(|| a.media_type.cmp(&b.media_type))
        });

        Ok(ChatAnalytics {
            chat_jid: chat_jid.trim().to_string(),
            chat_name,
            total_messages,
            inbound_messages,
            outbound_messages,
            media_messages,
            starred_messages,
            first_message_at: first_ts.map(ts_to_utc),
            last_message_at: last_ts.map(ts_to_utc),
            avg_owner_reply_seconds,
            peak_hours_utc,
            top_participants,
            media_breakdown,
        })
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

        let ph = vec!["?"; variants.len()].join(", ");
        let mut wheres = vec![
            format!("m.chat_jid IN ({ph})"),
            "COALESCE(m.is_deleted, 0) = 0".to_string(),
        ];
        let mut params_vec: Vec<Value> = variants.into_iter().map(Value::Text).collect();

        if let Some(a) = after {
            wheres.push("m.timestamp > ?".to_string());
            params_vec.push(Value::Integer(a.timestamp()));
        }
        if let Some(b) = before {
            wheres.push("m.timestamp < ?".to_string());
            params_vec.push(Value::Integer(b.timestamp()));
        }
        if !include_locked {
            wheres.push(MSG_NOT_LOCKED_PREDICATE.to_string());
        }

        params_vec.push(Value::Integer(fetch_limit));
        let sql = format!(
            "{BASE_MESSAGE_SELECT} WHERE {} ORDER BY m.timestamp ASC, m.rowid ASC LIMIT ?",
            wheres.join(" AND ")
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(params_vec), map_message_row)?;
        let mut msgs = rows.collect::<Result<Vec<_>, _>>()?;
        let truncated = msgs.len() > cap;
        if truncated {
            msgs.truncate(cap);
        }
        attach_reactions(&conn, &mut msgs)?;
        Ok((chat_name, msgs, truncated))
    }
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    if needle.len() < 3 {
        return false;
    }
    let mut chars = needle.chars();
    let Some(mut target) = chars.next() else {
        return true;
    };
    for ch in haystack.chars() {
        if ch == target {
            match chars.next() {
                Some(next) => target = next,
                None => return true,
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::sqlite::{UpsertChat, UpsertContact, UpsertMessage};

    #[test]
    fn computes_unanswered_triage_analytics_fuzzy_contacts_and_export() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteMessageStore::open(&dir.path().join("intel.db")).unwrap();
        let now = Utc::now();

        store
            .upsert_contact(UpsertContact {
                jid: "56911112222@s.whatsapp.net",
                phone: "56911112222",
                push_name: Some("José"),
                full_name: Some("José Ramón Simó"),
            })
            .unwrap();
        store
            .upsert_chat(UpsertChat {
                jid: "56911112222@s.whatsapp.net",
                name: Some("José Ramón Simó"),
                last_message_time: Some(now),
            })
            .unwrap();

        let fuzzy = store.search_contacts_fuzzy("jose simo", false).unwrap();
        assert_eq!(fuzzy.len(), 1);
        assert_eq!(fuzzy[0].jid, "56911112222@s.whatsapp.net");

        store
            .upsert_message(&UpsertMessage {
                id: "m1".to_string(),
                chat_jid: "56911112222@s.whatsapp.net".to_string(),
                chat_name: None,
                sender: "56911112222@s.whatsapp.net".to_string(),
                content: "¿Revisaste el contrato?".to_string(),
                timestamp: now - Duration::minutes(40),
                is_from_me: false,
                media_type: None,
                filename: None,
                mime_type: None,
                quoted_message_id: None,
                is_edited: false,
                is_deleted: false,
                is_forwarded: false,
                direct_path: None,
                media_url: None,
                media_key: None,
                file_sha256: None,
                file_enc_sha256: None,
                file_length: None,
                sticker_audio: None,
            })
            .unwrap();
        store
            .upsert_message(&UpsertMessage {
                id: "m2".to_string(),
                chat_jid: "56911112222@s.whatsapp.net".to_string(),
                chat_name: None,
                sender: "me".to_string(),
                content: "Sí, te envío comentarios".to_string(),
                timestamp: now - Duration::minutes(38),
                is_from_me: true,
                media_type: None,
                filename: None,
                mime_type: None,
                quoted_message_id: Some("m1".to_string()),
                is_edited: false,
                is_deleted: false,
                is_forwarded: false,
                direct_path: None,
                media_url: None,
                media_key: None,
                file_sha256: None,
                file_enc_sha256: None,
                file_length: None,
                sticker_audio: None,
            })
            .unwrap();
        store
            .upsert_message(&UpsertMessage {
                id: "m3".to_string(),
                chat_jid: "56911112222@s.whatsapp.net".to_string(),
                chat_name: None,
                sender: "56911112222@s.whatsapp.net".to_string(),
                content: "Perfecto, quedo atento al PDF".to_string(),
                timestamp: now - Duration::minutes(25),
                is_from_me: false,
                media_type: Some("document".to_string()),
                filename: Some("borrador.pdf".to_string()),
                mime_type: Some("application/pdf".to_string()),
                quoted_message_id: None,
                is_edited: false,
                is_deleted: false,
                is_forwarded: false,
                direct_path: None,
                media_url: None,
                media_key: None,
                file_sha256: None,
                file_enc_sha256: None,
                file_length: None,
                sticker_audio: None,
            })
            .unwrap();

        let unanswered = store
            .list_unanswered_chats(5, true, true, 20, None, false)
            .unwrap();
        assert_eq!(unanswered.len(), 1);
        assert_eq!(unanswered[0].chat_jid, "56911112222@s.whatsapp.net");
        assert!(unanswered[0].waiting_minutes >= 24);

        let analytics = store
            .get_chat_analytics("56911112222@s.whatsapp.net", Some(7), false)
            .unwrap();
        assert_eq!(analytics.total_messages, 3);
        assert_eq!(analytics.inbound_messages, 2);
        assert_eq!(analytics.outbound_messages, 1);
        assert_eq!(analytics.media_messages, 1);
        assert_eq!(analytics.avg_owner_reply_seconds, Some(120.0));

        let (_, exported, truncated) = store
            .export_chat_messages("56911112222@s.whatsapp.net", None, None, 10, false)
            .unwrap();
        assert!(!truncated);
        assert_eq!(exported.len(), 3);
        assert_eq!(exported[0].id, "m1");
        assert_eq!(exported[2].id, "m3");
    }
}

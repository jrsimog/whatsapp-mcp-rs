use std::collections::HashMap;
use std::path::Path;

use chrono::{DateTime, Duration, Utc};
use rusqlite::{OptionalExtension, params, params_from_iter, types::Value};

use super::SqliteMessageStore;
use super::types::{StoredEvent, StoredPoll, StoredPollVote, expand_single_jid, ts_to_utc};
use crate::domain::models::{CallRecord, StatusUpdateRecord, StoreStats};
use crate::domain::telemetry::{
    ToolUsageStat, UsageSummary, collect_process_stats, percentile_sorted,
};
use crate::error::{AppError, AppResult};

impl SqliteMessageStore {
    pub fn stats(&self) -> AppResult<StoreStats> {
        let conn = self.read_conn()?;
        let chats: i64 = conn.query_row("SELECT COUNT(*) FROM chats", [], |r| r.get(0))?;
        let messages: i64 = conn.query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))?;
        let contacts: i64 = conn.query_row("SELECT COUNT(*) FROM contacts", [], |r| r.get(0))?;
        let lid_mappings: i64 =
            conn.query_row("SELECT COUNT(*) FROM lid_mappings", [], |r| r.get(0))?;
        let reactions: i64 = conn.query_row("SELECT COUNT(*) FROM reactions", [], |r| r.get(0))?;
        Ok(StoreStats {
            chats: chats.max(0) as u64,
            messages: messages.max(0) as u64,
            contacts: contacts.max(0) as u64,
            lid_mappings: lid_mappings.max(0) as u64,
            reactions: reactions.max(0) as u64,
        })
    }

    pub fn upsert_call(&self, call: &CallRecord) -> AppResult<()> {
        let conn = self.write_conn()?;
        conn.execute(
            r#"
            INSERT INTO calls (call_id, caller_jid, group_jid, is_video, is_group, status, timestamp)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            ON CONFLICT(call_id) DO UPDATE SET
                status = excluded.status,
                timestamp = MAX(calls.timestamp, excluded.timestamp)
            "#,
            params![
                call.call_id,
                call.caller_jid,
                call.group_jid,
                i64::from(call.is_video),
                i64::from(call.is_group),
                call.status,
                call.timestamp.timestamp(),
            ],
        )?;
        Ok(())
    }

    pub fn list_calls(
        &self,
        limit: usize,
        page: usize,
        missed_only: bool,
        include_locked: bool,
    ) -> AppResult<Vec<CallRecord>> {
        let conn = self.read_conn()?;
        let limit = limit.clamp(1, 200) as i64;
        let offset = (page.saturating_mul(limit as usize)) as i64;

        let mut wheres = Vec::new();
        if missed_only {
            wheres.push("ca.status = 'missed'".to_string());
        }
        if !include_locked {
            wheres.push(
                r#"(
                    COALESCE(ch.is_locked, 0) = 0
                    AND COALESCE(ch_pn.is_locked, 0) = 0
                    AND NOT EXISTS (
                        SELECT 1 FROM lid_mappings lm_lk
                        JOIN chats c_lk ON c_lk.jid = lm_lk.lid
                        WHERE lm_lk.pn_jid = ca.caller_jid AND c_lk.is_locked = 1
                    )
                )"#
                .to_string(),
            );
        }

        let where_clause = if wheres.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", wheres.join(" AND "))
        };

        let sql = format!(
            r#"
            SELECT
                ca.call_id,
                COALESCE(lm.pn_jid, ca.caller_jid) AS resolved_caller,
                COALESCE(
                    NULLIF(ct.full_name, ''),
                    NULLIF(ct_pn.full_name, ''),
                    NULLIF(ct.push_name, ''),
                    NULLIF(ct_pn.push_name, ''),
                    NULLIF(ch.name, ''),
                    NULLIF(ch_pn.name, '')
                ) AS caller_name,
                ca.group_jid,
                ca.is_video,
                ca.is_group,
                ca.status,
                ca.timestamp
            FROM calls ca
            LEFT JOIN lid_mappings lm ON ca.caller_jid = lm.lid
            LEFT JOIN chats ch ON ca.caller_jid = ch.jid
            LEFT JOIN chats ch_pn ON lm.pn_jid = ch_pn.jid
            LEFT JOIN contacts ct ON ca.caller_jid = ct.jid
            LEFT JOIN contacts ct_pn ON lm.pn_jid = ct_pn.jid
            {where_clause}
            ORDER BY ca.timestamp DESC
            LIMIT ?1 OFFSET ?2
            "#
        );

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![limit, offset], |row| {
            let is_video: i64 = row.get(4)?;
            let is_group: i64 = row.get(5)?;
            let ts: i64 = row.get(7)?;
            Ok(CallRecord {
                call_id: row.get(0)?,
                caller_jid: row.get(1)?,
                caller_name: row.get(2)?,
                group_jid: row.get(3)?,
                is_video: is_video != 0,
                is_group: is_group != 0,
                status: row.get(6)?,
                timestamp: ts_to_utc(ts),
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(AppError::from)
    }

    pub fn set_metadata(&self, key: &str, value: &str) -> AppResult<()> {
        let conn = self.write_conn()?;
        let now = Utc::now().timestamp();
        conn.execute(
            r#"
            INSERT INTO app_metadata (key, value, updated_at)
            VALUES (?1, ?2, ?3)
            ON CONFLICT(key) DO UPDATE SET
                value = excluded.value,
                updated_at = excluded.updated_at
            "#,
            params![key, value, now],
        )?;
        Ok(())
    }

    pub fn get_metadata(&self, key: &str) -> AppResult<Option<String>> {
        let conn = self.read_conn()?;
        conn.query_row(
            "SELECT value FROM app_metadata WHERE key = ?1",
            [key],
            |r| r.get(0),
        )
        .optional()
        .map_err(AppError::from)
    }

    pub fn upsert_poll(&self, poll: &StoredPoll) -> AppResult<()> {
        let conn = self.write_conn()?;
        let options_json = serde_json::to_string(&poll.options)
            .map_err(|e| AppError::Protocol(format!("failed serializing poll options: {e}")))?;
        conn.execute(
            r#"
            INSERT INTO polls (
                message_id, chat_jid, creator_jid, question, options_json,
                message_secret, selectable_count, timestamp
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
            ON CONFLICT(message_id, chat_jid) DO UPDATE SET
                creator_jid = excluded.creator_jid,
                question = excluded.question,
                options_json = excluded.options_json,
                message_secret = excluded.message_secret,
                selectable_count = excluded.selectable_count,
                timestamp = excluded.timestamp
            "#,
            params![
                poll.message_id,
                poll.chat_jid,
                poll.creator_jid,
                poll.question,
                options_json,
                poll.message_secret,
                i64::from(poll.selectable_count),
                poll.timestamp.timestamp(),
            ],
        )?;
        Ok(())
    }

    pub fn get_poll(&self, chat_jid: &str, message_id: &str) -> AppResult<Option<StoredPoll>> {
        let conn = self.read_conn()?;
        let variants = expand_single_jid(&conn, chat_jid)?;
        if variants.is_empty() {
            return Ok(None);
        }
        let ph = vec!["?"; variants.len()].join(", ");
        let sql = format!(
            r#"
            SELECT message_id, chat_jid, creator_jid, question, options_json,
                   message_secret, selectable_count, timestamp
            FROM polls
            WHERE message_id = ? AND chat_jid IN ({ph})
            LIMIT 1
            "#
        );
        let mut params_vec = Vec::with_capacity(1 + variants.len());
        params_vec.push(Value::Text(message_id.trim().to_string()));
        for c in variants {
            params_vec.push(Value::Text(c));
        }
        conn.query_row(&sql, params_from_iter(params_vec), |row| {
            let options_raw: String = row.get(4)?;
            let options: Vec<String> = serde_json::from_str(&options_raw).unwrap_or_default();
            let selectable: i64 = row.get(6)?;
            let ts: i64 = row.get(7)?;
            Ok(StoredPoll {
                message_id: row.get(0)?,
                chat_jid: row.get(1)?,
                creator_jid: row.get(2)?,
                question: row.get(3)?,
                options,
                message_secret: row.get(5)?,
                selectable_count: u32::try_from(selectable.max(0)).unwrap_or(1),
                timestamp: ts_to_utc(ts),
            })
        })
        .optional()
        .map_err(AppError::from)
    }

    pub fn upsert_poll_vote(&self, vote: &StoredPollVote) -> AppResult<()> {
        let conn = self.write_conn()?;
        conn.execute(
            r#"
            INSERT INTO poll_votes (poll_message_id, chat_jid, voter_jid, enc_payload, enc_iv, timestamp)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6)
            ON CONFLICT(poll_message_id, chat_jid, voter_jid) DO UPDATE SET
                enc_payload = excluded.enc_payload,
                enc_iv = excluded.enc_iv,
                timestamp = excluded.timestamp
            "#,
            params![
                vote.poll_message_id,
                vote.chat_jid,
                vote.voter_jid,
                vote.enc_payload,
                vote.enc_iv,
                vote.timestamp.timestamp(),
            ],
        )?;
        Ok(())
    }

    pub fn list_poll_votes(
        &self,
        chat_jid: &str,
        poll_message_id: &str,
    ) -> AppResult<Vec<StoredPollVote>> {
        let conn = self.read_conn()?;
        let variants = expand_single_jid(&conn, chat_jid)?;
        if variants.is_empty() {
            return Ok(Vec::new());
        }
        let ph = vec!["?"; variants.len()].join(", ");
        let sql = format!(
            r#"
            SELECT poll_message_id, chat_jid, voter_jid, enc_payload, enc_iv, timestamp
            FROM poll_votes
            WHERE poll_message_id = ? AND chat_jid IN ({ph})
            ORDER BY timestamp ASC
            "#
        );
        let mut params_vec = Vec::with_capacity(1 + variants.len());
        params_vec.push(Value::Text(poll_message_id.trim().to_string()));
        for c in variants {
            params_vec.push(Value::Text(c));
        }
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(params_vec), |row| {
            let ts: i64 = row.get(5)?;
            Ok(StoredPollVote {
                poll_message_id: row.get(0)?,
                chat_jid: row.get(1)?,
                voter_jid: row.get(2)?,
                enc_payload: row.get(3)?,
                enc_iv: row.get(4)?,
                timestamp: ts_to_utc(ts),
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(AppError::from)
    }

    pub fn upsert_event(&self, ev: &StoredEvent) -> AppResult<()> {
        let conn = self.write_conn()?;
        conn.execute(
            r#"
            INSERT INTO events (message_id, chat_jid, creator_jid, name, message_secret, timestamp)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6)
            ON CONFLICT(message_id, chat_jid) DO UPDATE SET
                creator_jid = excluded.creator_jid,
                name = excluded.name,
                message_secret = excluded.message_secret,
                timestamp = excluded.timestamp
            "#,
            params![
                ev.message_id,
                ev.chat_jid,
                ev.creator_jid,
                ev.name,
                ev.message_secret,
                ev.timestamp.timestamp(),
            ],
        )?;
        Ok(())
    }

    pub fn get_event(&self, chat_jid: &str, message_id: &str) -> AppResult<Option<StoredEvent>> {
        let conn = self.read_conn()?;
        let variants = expand_single_jid(&conn, chat_jid)?;
        if variants.is_empty() {
            return Ok(None);
        }
        let ph = vec!["?"; variants.len()].join(", ");
        let sql = format!(
            r#"
            SELECT message_id, chat_jid, creator_jid, name, message_secret, timestamp
            FROM events
            WHERE message_id = ? AND chat_jid IN ({ph})
            LIMIT 1
            "#
        );
        let mut params_vec = Vec::with_capacity(1 + variants.len());
        params_vec.push(Value::Text(message_id.trim().to_string()));
        for c in variants {
            params_vec.push(Value::Text(c));
        }
        conn.query_row(&sql, params_from_iter(params_vec), |row| {
            let ts: i64 = row.get(5)?;
            Ok(StoredEvent {
                message_id: row.get(0)?,
                chat_jid: row.get(1)?,
                creator_jid: row.get(2)?,
                name: row.get(3)?,
                message_secret: row.get(4)?,
                timestamp: ts_to_utc(ts),
            })
        })
        .optional()
        .map_err(AppError::from)
    }

    /// Lists WhatsApp Status/Story updates from `status@broadcast`, optionally filtered by sender.
    pub fn list_statuses(
        &self,
        sender_filter: Option<&str>,
        after: Option<DateTime<Utc>>,
        limit: usize,
        page: usize,
        include_locked: bool,
    ) -> AppResult<Vec<StatusUpdateRecord>> {
        let conn = self.read_conn()?;
        let limit = limit.clamp(1, 200) as i64;
        let offset = (page.saturating_mul(limit as usize)) as i64;

        let mut wheres = vec!["m.chat_jid = 'status@broadcast'".to_string()];
        let mut params_vec: Vec<Value> = Vec::new();

        if !include_locked {
            wheres.push(
                r#"(
                    COALESCE(sc_lock.is_locked, 0) = 0
                    AND NOT EXISTS (
                        SELECT 1 FROM lid_mappings lm_slk
                        JOIN chats c_slk ON c_slk.jid = lm_slk.lid
                        WHERE lm_slk.pn_jid = COALESCE(lm_sender.pn_jid, m.sender) AND c_slk.is_locked = 1
                    )
                )"#
                .to_string(),
            );
        }

        if let Some(after_dt) = after {
            wheres.push("m.timestamp > ?".to_string());
            params_vec.push(Value::Integer(after_dt.timestamp()));
        }

        if let Some(sender) = sender_filter.map(str::trim).filter(|s| !s.is_empty()) {
            let pat = format!("%{}%", sender.trim_start_matches('+'));
            wheres.push(
                "(LOWER(COALESCE(ct.full_name, ct_pn.full_name, ct.push_name, ct_pn.push_name, '')) LIKE LOWER(?) OR m.sender LIKE ? OR COALESCE(lm_sender.pn_jid, '') LIKE ?)"
                    .to_string(),
            );
            params_vec.push(Value::Text(pat.clone()));
            params_vec.push(Value::Text(pat.clone()));
            params_vec.push(Value::Text(pat));
        }

        params_vec.push(Value::Integer(limit));
        params_vec.push(Value::Integer(offset));

        let sql = format!(
            r#"
            SELECT
                m.id,
                COALESCE(lm_sender.pn_jid, m.sender) AS resolved_sender,
                COALESCE(
                    NULLIF(ct.full_name, ''),
                    NULLIF(ct_pn.full_name, ''),
                    NULLIF(ct.push_name, ''),
                    NULLIF(ct_pn.push_name, ''),
                    NULLIF(sc_lock.name, '')
                ) AS sender_name,
                m.content,
                m.timestamp,
                m.is_from_me,
                m.media_type,
                m.mime_type
            FROM messages m
            LEFT JOIN lid_mappings lm_sender ON m.sender = lm_sender.lid
            LEFT JOIN contacts ct ON m.sender = ct.jid
            LEFT JOIN contacts ct_pn ON lm_sender.pn_jid = ct_pn.jid
            LEFT JOIN chats sc_lock ON COALESCE(lm_sender.pn_jid, m.sender) = sc_lock.jid
            WHERE {}
            ORDER BY m.timestamp DESC
            LIMIT ? OFFSET ?
            "#,
            wheres.join(" AND ")
        );

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(params_vec), |row| {
            let ts: i64 = row.get(4)?;
            let is_from_me: i64 = row.get(5)?;
            Ok(StatusUpdateRecord {
                id: row.get(0)?,
                sender: row.get(1)?,
                sender_name: row.get(2)?,
                content: row.get(3)?,
                timestamp: ts_to_utc(ts),
                is_from_me: is_from_me != 0,
                media_type: row.get(6)?,
                mime_type: row.get(7)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(AppError::from)
    }

    pub fn record_tool_usage(
        &self,
        source: &str,
        tool: &str,
        latency_ms: f64,
        response_bytes: usize,
        success: bool,
    ) -> AppResult<()> {
        let conn = self.write_conn()?;
        let ts = Utc::now().timestamp();
        let est_tokens = (response_bytes / 4) as i64;
        conn.execute(
            r#"
            INSERT INTO tool_usage (ts, source, tool, latency_ms, response_bytes, est_tokens, success)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            "#,
            params![
                ts,
                source,
                tool,
                latency_ms,
                response_bytes as i64,
                est_tokens,
                i64::from(success)
            ],
        )?;
        Ok(())
    }

    /// Aggregates per-tool consumption/latency stats plus live process and store metrics.
    pub fn usage_stats(&self, window_hours: u64, store_dir: &Path) -> AppResult<UsageSummary> {
        let hours = window_hours.clamp(1, 24 * 365);
        let cutoff = (Utc::now() - Duration::hours(hours as i64)).timestamp();
        let store_stats = self.stats()?;
        let resources = collect_process_stats(store_dir);

        let conn = self.read_conn()?;
        let mut stmt = conn.prepare_cached(
            r#"
            SELECT tool, latency_ms, response_bytes, est_tokens, success
            FROM tool_usage
            WHERE ts >= ?1
            ORDER BY tool ASC, latency_ms ASC
            "#,
        )?;

        struct Acc {
            latencies: Vec<f64>,
            errors: u64,
            total_bytes: u64,
            est_tokens: u64,
        }

        let mut grouped: HashMap<String, Acc> = HashMap::new();
        let mut total_calls = 0u64;
        let mut total_errors = 0u64;
        let mut total_response_bytes = 0u64;
        let mut total_est_tokens = 0u64;

        let rows = stmt.query_map([cutoff], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, f64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
            ))
        })?;

        for row in rows {
            let (tool, lat, bytes_i, tokens_i, ok_i) = row?;
            let bytes = bytes_i.max(0) as u64;
            let tokens = tokens_i.max(0) as u64;
            let is_err = ok_i == 0;

            total_calls += 1;
            if is_err {
                total_errors += 1;
            }
            total_response_bytes += bytes;
            total_est_tokens += tokens;

            let entry = grouped.entry(tool).or_insert_with(|| Acc {
                latencies: Vec::new(),
                errors: 0,
                total_bytes: 0,
                est_tokens: 0,
            });
            entry.latencies.push(lat);
            if is_err {
                entry.errors += 1;
            }
            entry.total_bytes += bytes;
            entry.est_tokens += tokens;
        }

        let mut by_tool: Vec<ToolUsageStat> = grouped
            .into_iter()
            .map(|(tool, mut acc)| {
                acc.latencies
                    .sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                let calls = acc.latencies.len() as u64;
                let sum: f64 = acc.latencies.iter().sum();
                let avg_ms = if calls > 0 {
                    ((sum / calls as f64) * 100.0).round() / 100.0
                } else {
                    0.0
                };
                ToolUsageStat {
                    tool,
                    calls,
                    errors: acc.errors,
                    avg_ms,
                    p50_ms: percentile_sorted(&acc.latencies, 0.50),
                    p95_ms: percentile_sorted(&acc.latencies, 0.95),
                    total_bytes: acc.total_bytes,
                    est_tokens: acc.est_tokens,
                }
            })
            .collect();

        by_tool.sort_by(|a, b| b.calls.cmp(&a.calls).then_with(|| a.tool.cmp(&b.tool)));

        Ok(UsageSummary {
            window_hours: hours,
            total_calls,
            total_errors,
            total_response_bytes,
            total_est_tokens,
            by_tool,
            resources,
            store: store_stats,
        })
    }

    /// Exports all chats, messages, contacts, and LID mappings in deterministic order for `vault export`.
    pub fn export_vault_payload(&self) -> AppResult<super::VaultPayload> {
        let conn = self.read_conn()?;

        let mut chat_stmt = conn.prepare(
            "SELECT jid, name, is_group, last_message_time, unread_count, marked_as_unread,
                    is_archived, is_pinned, mute_until, is_locked
             FROM chats ORDER BY jid ASC",
        )?;
        let chats = chat_stmt
            .query_map([], |row| {
                Ok(super::VaultChatRow {
                    jid: row.get(0)?,
                    name: row.get(1)?,
                    is_group: row.get::<_, i64>(2)? != 0,
                    last_message_time: row.get(3)?,
                    unread_count: row.get(4)?,
                    marked_as_unread: row.get::<_, i64>(5)? != 0,
                    is_archived: row.get::<_, i64>(6)? != 0,
                    is_pinned: row.get::<_, i64>(7)? != 0,
                    mute_until: row.get(8)?,
                    is_locked: row.get::<_, i64>(9)? != 0,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let mut msg_stmt = conn.prepare(
            "SELECT id, chat_jid, sender, content, timestamp, is_from_me,
                    media_type, filename, mime_type, quoted_message_id,
                    is_edited, is_deleted, is_forwarded, is_starred
             FROM messages ORDER BY timestamp ASC, chat_jid ASC, id ASC",
        )?;
        let messages = msg_stmt
            .query_map([], |row| {
                Ok(super::VaultMessageRow {
                    id: row.get(0)?,
                    chat_jid: row.get(1)?,
                    sender: row.get(2)?,
                    content: row.get(3)?,
                    timestamp: row.get(4)?,
                    is_from_me: row.get::<_, i64>(5)? != 0,
                    media_type: row.get(6)?,
                    filename: row.get(7)?,
                    mime_type: row.get(8)?,
                    quoted_message_id: row.get(9)?,
                    is_edited: row.get::<_, i64>(10)? != 0,
                    is_deleted: row.get::<_, i64>(11)? != 0,
                    is_forwarded: row.get::<_, i64>(12)? != 0,
                    is_starred: row.get::<_, i64>(13)? != 0,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let mut contact_stmt =
            conn.prepare("SELECT jid, phone, push_name, full_name FROM contacts ORDER BY jid ASC")?;
        let contacts = contact_stmt
            .query_map([], |row| {
                Ok(super::VaultContactRow {
                    jid: row.get(0)?,
                    phone: row.get(1)?,
                    push_name: row.get(2)?,
                    full_name: row.get(3)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let mut lid_stmt = conn.prepare("SELECT lid, pn_jid FROM lid_mappings ORDER BY lid ASC")?;
        let lid_mappings = lid_stmt
            .query_map([], |row| {
                Ok(super::VaultLidRow {
                    lid: row.get(0)?,
                    pn_jid: row.get(1)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(super::VaultPayload {
            chats,
            messages,
            contacts,
            lid_mappings,
        })
    }

    /// Idempotently merges a portable [`super::VaultPayload`] inside a single atomic SQLite transaction.
    pub fn merge_vault_payload(
        &self,
        payload: &super::VaultPayload,
    ) -> AppResult<(usize, usize, usize, usize)> {
        let mut conn = self.write_conn()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let now = Utc::now().timestamp();

        {
            let mut lid_stmt = tx.prepare_cached(
                "INSERT INTO lid_mappings (lid, pn_jid, phone, updated_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(lid) DO UPDATE SET
                    pn_jid = excluded.pn_jid,
                    phone = excluded.phone,
                    updated_at = excluded.updated_at",
            )?;
            for row in &payload.lid_mappings {
                let phone = crate::domain::jid::extract_phone(&row.pn_jid);
                lid_stmt.execute(params![row.lid, row.pn_jid, phone, now])?;
            }

            let mut contact_stmt = tx.prepare_cached(
                "INSERT INTO contacts (jid, phone, push_name, full_name, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(jid) DO UPDATE SET
                    phone = COALESCE(NULLIF(excluded.phone, ''), contacts.phone),
                    push_name = COALESCE(NULLIF(excluded.push_name, ''), contacts.push_name),
                    full_name = COALESCE(NULLIF(excluded.full_name, ''), contacts.full_name),
                    updated_at = excluded.updated_at",
            )?;
            for row in &payload.contacts {
                contact_stmt.execute(params![
                    row.jid,
                    row.phone,
                    row.push_name,
                    row.full_name,
                    now
                ])?;
            }

            let mut chat_stmt = tx.prepare_cached(
                "INSERT INTO chats (
                    jid, name, is_group, last_message_time, unread_count,
                    marked_as_unread, is_archived, is_pinned, mute_until, is_locked, updated_at
                 )
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                 ON CONFLICT(jid) DO UPDATE SET
                    name = COALESCE(NULLIF(excluded.name, ''), chats.name),
                    last_message_time = CASE
                        WHEN chats.last_message_time IS NULL THEN excluded.last_message_time
                        WHEN excluded.last_message_time IS NULL THEN chats.last_message_time
                        WHEN excluded.last_message_time > chats.last_message_time THEN excluded.last_message_time
                        ELSE chats.last_message_time
                    END,
                    is_pinned = MAX(chats.is_pinned, excluded.is_pinned),
                    is_locked = MAX(chats.is_locked, excluded.is_locked),
                    updated_at = excluded.updated_at",
            )?;
            for row in &payload.chats {
                chat_stmt.execute(params![
                    row.jid,
                    row.name,
                    i64::from(row.is_group),
                    row.last_message_time,
                    row.unread_count,
                    i64::from(row.marked_as_unread),
                    i64::from(row.is_archived),
                    i64::from(row.is_pinned),
                    row.mute_until,
                    i64::from(row.is_locked),
                    now
                ])?;
            }

            let mut msg_stmt = tx.prepare_cached(
                "INSERT INTO messages (
                    id, chat_jid, sender, content, timestamp, is_from_me,
                    media_type, filename, mime_type, quoted_message_id,
                    is_edited, is_deleted, is_forwarded, is_starred
                 )
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
                 ON CONFLICT(id, chat_jid) DO UPDATE SET
                    content = CASE
                        WHEN messages.is_deleted = 1 THEN messages.content
                        WHEN excluded.content <> '' THEN excluded.content
                        ELSE messages.content
                    END,
                    is_edited = MAX(messages.is_edited, excluded.is_edited),
                    is_deleted = MAX(messages.is_deleted, excluded.is_deleted),
                    is_forwarded = MAX(messages.is_forwarded, excluded.is_forwarded),
                    is_starred = MAX(messages.is_starred, excluded.is_starred)",
            )?;
            for row in &payload.messages {
                msg_stmt.execute(params![
                    row.id,
                    row.chat_jid,
                    row.sender,
                    row.content,
                    row.timestamp,
                    i64::from(row.is_from_me),
                    row.media_type,
                    row.filename,
                    row.mime_type,
                    row.quoted_message_id,
                    i64::from(row.is_edited),
                    i64::from(row.is_deleted),
                    i64::from(row.is_forwarded),
                    i64::from(row.is_starred)
                ])?;
            }
        }

        tx.commit()?;
        Ok((
            payload.chats.len(),
            payload.messages.len(),
            payload.contacts.len(),
            payload.lid_mappings.len(),
        ))
    }
}

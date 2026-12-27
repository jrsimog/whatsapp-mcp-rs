//! Durable SQLite WAL outbox for scheduled outbound WhatsApp messages.

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use uuid::Uuid;

use super::SqliteMessageStore;
use super::types::{collect_locked_chat_jids, expand_allowed_jids, ts_to_utc};
use crate::domain::jid::normalize_recipient;
use crate::domain::models::ScheduledMessageRecord;
use crate::error::{AppError, AppResult};

/// Parameters for enqueuing a persistent scheduled outbound text message.
#[derive(Debug, Clone)]
pub struct EnqueueScheduledMessage<'a> {
    pub recipient: &'a str,
    pub recipient_name: Option<&'a str>,
    pub message: &'a str,
    pub reply_to_message_id: Option<&'a str>,
    pub mentions: &'a [String],
    pub send_at: DateTime<Utc>,
}

macro_rules! outbox_cols {
    () => {
        "id, recipient, recipient_name, message, reply_to_message_id, mentions_json, send_at, created_at, status, attempts, sent_message_id, last_error"
    };
}

const INSERT_SCHEDULED_SQL: &str = r#"
INSERT INTO scheduled_messages (
    id, recipient, recipient_name, message, reply_to_message_id,
    mentions_json, send_at, created_at, status, attempts, updated_at
)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'pending', 0, ?8)
"#;

const SELECT_SCHEDULED_BY_STATUS_FILTERED_SQL: &str = concat!(
    "SELECT ",
    outbox_cols!(),
    " FROM scheduled_messages WHERE status = ?1",
    " AND (?2 = 1 OR NOT EXISTS (SELECT 1 FROM chats c WHERE c.jid = scheduled_messages.recipient AND COALESCE(c.is_locked, 0) = 1))",
    " ORDER BY send_at ASC, created_at DESC"
);

const SELECT_SCHEDULED_ALL_FILTERED_SQL: &str = concat!(
    "SELECT ",
    outbox_cols!(),
    " FROM scheduled_messages",
    " WHERE (?1 = 1 OR NOT EXISTS (SELECT 1 FROM chats c WHERE c.jid = scheduled_messages.recipient AND COALESCE(c.is_locked, 0) = 1))",
    " ORDER BY CASE WHEN status = 'pending' THEN 0 ELSE 1 END, send_at ASC, created_at DESC"
);

const SELECT_SCHEDULED_BY_ID_SQL: &str = concat!(
    "SELECT ",
    outbox_cols!(),
    " FROM scheduled_messages WHERE id = ?1"
);

const SELECT_DUE_SCHEDULED_SQL: &str = concat!(
    "SELECT ",
    outbox_cols!(),
    " FROM scheduled_messages WHERE status = 'pending' AND send_at <= ?1 ORDER BY send_at ASC LIMIT ?2"
);

const CANCEL_PENDING_SQL: &str = "UPDATE scheduled_messages SET status = 'cancelled', updated_at = ?1 WHERE id = ?2 AND status = 'pending'";

const RECOVER_SENDING_SQL: &str =
    "UPDATE scheduled_messages SET status = 'pending', updated_at = ?1 WHERE status = 'sending'";

const CLAIM_SENDING_SQL: &str = "UPDATE scheduled_messages SET status = 'sending', attempts = attempts + 1, updated_at = ?1 WHERE id = ?2";

const IS_SCHEDULED_SENDING_SQL: &str =
    "SELECT 1 FROM scheduled_messages WHERE id = ?1 AND status = 'sending' LIMIT 1";

const MARK_SENT_SQL: &str = "UPDATE scheduled_messages SET status = 'sent', sent_message_id = ?1, last_error = NULL, updated_at = ?2 WHERE id = ?3 AND status = 'sending'";

const DEFER_SENDING_SQL: &str = r#"
UPDATE scheduled_messages
SET status = 'pending',
    attempts = MAX(attempts - 1, 0),
    send_at = MAX(send_at, ?1),
    last_error = COALESCE(?2, last_error),
    updated_at = ?3
WHERE id = ?4 AND status = 'sending'
"#;

const RETRY_OR_FAIL_SQL: &str = r#"
UPDATE scheduled_messages
SET status = CASE WHEN attempts >= ?1 THEN 'failed' ELSE 'pending' END,
    send_at = CASE WHEN attempts >= ?1 THEN send_at ELSE ?2 END,
    last_error = ?3,
    updated_at = ?4
WHERE id = ?5 AND status = 'sending'
"#;

fn map_scheduled_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ScheduledMessageRecord> {
    let mentions_raw: String = row.get(5)?;
    let mentions: Vec<String> = serde_json::from_str(&mentions_raw).unwrap_or_default();
    let send_at_ts: i64 = row.get(6)?;
    let created_ts: i64 = row.get(7)?;
    let attempts_raw: i64 = row.get(9)?;
    Ok(ScheduledMessageRecord {
        id: row.get(0)?,
        recipient: row.get(1)?,
        recipient_name: row.get(2)?,
        message: row.get(3)?,
        reply_to_message_id: row.get(4)?,
        mentions,
        send_at: ts_to_utc(send_at_ts),
        created_at: ts_to_utc(created_ts),
        status: row.get(8)?,
        attempts: u32::try_from(attempts_raw.max(0)).unwrap_or(0),
        sent_message_id: row.get(10)?,
        last_error: row.get(11)?,
    })
}

fn collect_filtered_rows(
    rows: impl Iterator<Item = rusqlite::Result<ScheduledMessageRecord>>,
    locked_set: &HashSet<String>,
    include_locked: bool,
    allowed_set: Option<&HashSet<String>>,
    cap: usize,
    out: &mut Vec<ScheduledMessageRecord>,
) -> AppResult<()> {
    for item in rows {
        let rec = item?;
        let trimmed = rec.recipient.trim();
        let norm = normalize_recipient(trimmed).ok();
        if !include_locked
            && (locked_set.contains(trimmed)
                || norm.as_deref().is_some_and(|n| locked_set.contains(n)))
        {
            continue;
        }
        if let Some(allowed) = allowed_set
            && !allowed.contains(trimmed)
            && !norm.as_deref().is_some_and(|n| allowed.contains(n))
        {
            continue;
        }
        out.push(rec);
        if out.len() >= cap {
            break;
        }
    }
    Ok(())
}

impl SqliteMessageStore {
    /// Enqueues a new scheduled message into SQLite with status `pending`.
    pub fn enqueue_scheduled_message(
        &self,
        req: EnqueueScheduledMessage<'_>,
    ) -> AppResult<ScheduledMessageRecord> {
        if req.message.trim().is_empty() {
            return Err(AppError::Validation(
                "scheduled message text must not be empty".to_string(),
            ));
        }
        let id = Uuid::new_v4().to_string();
        let now = Utc::now();
        let mentions_json = serde_json::to_string(req.mentions)
            .map_err(|e| AppError::Storage(format!("failed serializing mentions: {e}")))?;

        let conn = self.write_conn()?;
        conn.prepare_cached(INSERT_SCHEDULED_SQL)?.execute(params![
            id,
            req.recipient,
            req.recipient_name,
            req.message,
            req.reply_to_message_id,
            mentions_json,
            req.send_at.timestamp(),
            now.timestamp(),
        ])?;

        Ok(ScheduledMessageRecord {
            id,
            recipient: req.recipient.to_string(),
            recipient_name: req.recipient_name.map(str::to_string),
            message: req.message.to_string(),
            reply_to_message_id: req.reply_to_message_id.map(str::to_string),
            mentions: req.mentions.to_vec(),
            send_at: req.send_at,
            created_at: now,
            status: "pending".to_string(),
            attempts: 0,
            sent_message_id: None,
            last_error: None,
        })
    }

    /// Lists scheduled messages filtered optionally by status (`pending`, `sending`, `sent`, `cancelled`, `failed`).
    pub fn list_scheduled_messages(
        &self,
        status_filter: Option<&str>,
        limit: usize,
    ) -> AppResult<Vec<ScheduledMessageRecord>> {
        self.list_scheduled_messages_filtered(status_filter, limit, true, None)
    }

    /// Lists scheduled messages applying lock-visibility and `--allow-chats` (PN/LID aware) before enforcing `limit`.
    pub fn list_scheduled_messages_filtered(
        &self,
        status_filter: Option<&str>,
        limit: usize,
        include_locked: bool,
        allowed_chats: Option<&HashSet<String>>,
    ) -> AppResult<Vec<ScheduledMessageRecord>> {
        let conn = self.read_conn()?;
        let cap = limit.clamp(1, 200);
        let include_flag = i64::from(include_locked);
        let locked_set: HashSet<String> = if include_locked {
            HashSet::new()
        } else {
            collect_locked_chat_jids(&conn)?.into_iter().collect()
        };
        let allowed_set: Option<HashSet<String>> = match allowed_chats {
            Some(allowed) => Some(expand_allowed_jids(&conn, allowed)?.into_iter().collect()),
            None => None,
        };
        let clean_status = status_filter
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"))
            .map(str::to_ascii_lowercase);

        let mut out = Vec::with_capacity(cap.min(32));
        if let Some(status) = clean_status {
            let mut stmt = conn.prepare_cached(SELECT_SCHEDULED_BY_STATUS_FILTERED_SQL)?;
            let rows = stmt.query_map(params![status, include_flag], map_scheduled_row)?;
            collect_filtered_rows(
                rows,
                &locked_set,
                include_locked,
                allowed_set.as_ref(),
                cap,
                &mut out,
            )?;
        } else {
            let mut stmt = conn.prepare_cached(SELECT_SCHEDULED_ALL_FILTERED_SQL)?;
            let rows = stmt.query_map([include_flag], map_scheduled_row)?;
            collect_filtered_rows(
                rows,
                &locked_set,
                include_locked,
                allowed_set.as_ref(),
                cap,
                &mut out,
            )?;
        }
        Ok(out)
    }

    /// Returns `true` when the scheduled message currently remains in `sending` status.
    pub fn is_scheduled_message_sending(&self, id: &str) -> AppResult<bool> {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return Ok(false);
        }
        let conn = self.read_conn()?;
        let found: Option<i64> = conn
            .prepare_cached(IS_SCHEDULED_SENDING_SQL)?
            .query_row([trimmed], |r| r.get(0))
            .optional()?;
        Ok(found.is_some())
    }

    /// Fetches a single scheduled message by ID without mutating its status.
    pub fn get_scheduled_message(&self, id: &str) -> AppResult<Option<ScheduledMessageRecord>> {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let conn = self.read_conn()?;
        conn.prepare_cached(SELECT_SCHEDULED_BY_ID_SQL)?
            .query_row([trimmed], map_scheduled_row)
            .optional()
            .map_err(AppError::from)
    }

    /// Atomically cancels a `pending` scheduled message by ID inside an `IMMEDIATE` transaction.
    pub fn cancel_scheduled_message(&self, id: &str) -> AppResult<ScheduledMessageRecord> {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return Err(AppError::Validation(
                "scheduled message id must not be empty".to_string(),
            ));
        }
        let mut conn = self.write_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = Utc::now().timestamp();
        let updated = tx
            .prepare_cached(CANCEL_PENDING_SQL)?
            .execute(params![now, trimmed])?;
        let existing = tx
            .prepare_cached(SELECT_SCHEDULED_BY_ID_SQL)?
            .query_row([trimmed], map_scheduled_row)
            .optional()?;
        tx.commit()?;
        match (updated, existing) {
            (n, Some(rec)) if n > 0 => Ok(rec),
            (_, Some(rec)) => Err(AppError::Validation(format!(
                "cannot cancel scheduled message '{trimmed}' because its status is '{}'",
                rec.status
            ))),
            (_, None) => Err(AppError::NotFound(format!(
                "scheduled message '{trimmed}' not found"
            ))),
        }
    }

    /// Resets any rows stuck in `sending` after an unclean process termination back to `pending`.
    pub fn recover_interrupted_scheduled_messages(&self) -> AppResult<usize> {
        let conn = self.write_conn()?;
        let now = Utc::now().timestamp();
        let count = conn.prepare_cached(RECOVER_SENDING_SQL)?.execute([now])?;
        Ok(count)
    }

    /// Atomically claims due `pending` scheduled messages (`send_at <= now_ts`) and transitions them to `sending`.
    pub fn claim_due_scheduled_messages(
        &self,
        now_ts: i64,
        batch_limit: usize,
    ) -> AppResult<Vec<ScheduledMessageRecord>> {
        let cap = batch_limit.clamp(1, 32) as i64;
        let mut conn = self.write_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut claimed = Vec::new();
        {
            let mut stmt = tx.prepare_cached(SELECT_DUE_SCHEDULED_SQL)?;
            let rows = stmt.query_map(params![now_ts, cap], map_scheduled_row)?;
            for item in rows {
                claimed.push(item?);
            }
        }
        {
            let mut update_stmt = tx.prepare_cached(CLAIM_SENDING_SQL)?;
            for rec in &mut claimed {
                update_stmt.execute(params![now_ts, rec.id])?;
                rec.status = "sending".to_string();
                rec.attempts = rec.attempts.saturating_add(1);
            }
        }
        tx.commit()?;
        Ok(claimed)
    }

    /// Marks a claimed scheduled message as successfully delivered.
    pub fn mark_scheduled_sent(&self, id: &str, sent_message_id: Option<&str>) -> AppResult<()> {
        let conn = self.write_conn()?;
        let now = Utc::now().timestamp();
        conn.prepare_cached(MARK_SENT_SQL)?
            .execute(params![sent_message_id, now, id.trim()])?;
        Ok(())
    }

    /// Releases a claimed `sending` scheduled message back to `pending` without consuming an attempt.
    pub fn defer_scheduled_without_attempt(
        &self,
        id: &str,
        defer_secs: i64,
        note: Option<&str>,
    ) -> AppResult<()> {
        let conn = self.write_conn()?;
        let now = Utc::now().timestamp();
        let next_due = now.saturating_add(defer_secs.max(1));
        conn.prepare_cached(DEFER_SENDING_SQL)?
            .execute(params![next_due, note, now, id.trim()])?;
        Ok(())
    }

    /// Reschedules a failed delivery attempt with backoff, or marks it `failed` once `max_attempts` is reached.
    pub fn mark_scheduled_retry_or_failed(
        &self,
        id: &str,
        error_msg: &str,
        max_attempts: u32,
        retry_delay_secs: i64,
    ) -> AppResult<()> {
        let conn = self.write_conn()?;
        let now = Utc::now().timestamp();
        let next_due = now.saturating_add(retry_delay_secs.max(5));
        conn.prepare_cached(RETRY_OR_FAIL_SQL)?.execute(params![
            i64::from(max_attempts.max(1)),
            next_due,
            error_msg,
            now,
            id.trim()
        ])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    #[test]
    fn scheduled_outbox_lifecycle_claims_cancels_retries_and_completes() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteMessageStore::open(&dir.path().join("messages.db")).unwrap();
        let now = Utc::now();

        let future_item = store
            .enqueue_scheduled_message(EnqueueScheduledMessage {
                recipient: "15550001111@s.whatsapp.net",
                recipient_name: Some("Alice"),
                message: "Hola mañana",
                reply_to_message_id: None,
                mentions: &[],
                send_at: now + Duration::minutes(30),
            })
            .unwrap();
        assert_eq!(future_item.status, "pending");

        let cancelled = store.cancel_scheduled_message(&future_item.id).unwrap();
        assert_eq!(cancelled.status, "cancelled");
        assert!(store.cancel_scheduled_message(&future_item.id).is_err());

        let due_item = store
            .enqueue_scheduled_message(EnqueueScheduledMessage {
                recipient: "15550002222@s.whatsapp.net",
                recipient_name: Some("Bob"),
                message: "Recordatorio ahora",
                reply_to_message_id: Some("q-1"),
                mentions: &["15550002222@s.whatsapp.net".to_string()],
                send_at: now - Duration::seconds(5),
            })
            .unwrap();

        let claimed = store
            .claim_due_scheduled_messages(now.timestamp(), 10)
            .unwrap();
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].id, due_item.id);
        assert_eq!(claimed[0].attempts, 1);

        store
            .defer_scheduled_without_attempt(&due_item.id, 1, Some("rate limit backpressure"))
            .unwrap();
        let deferred = store.get_scheduled_message(&due_item.id).unwrap().unwrap();
        assert_eq!(deferred.status, "pending");
        assert_eq!(deferred.attempts, 0);
        assert_eq!(
            deferred.last_error.as_deref(),
            Some("rate limit backpressure")
        );

        let claimed_after_defer = store
            .claim_due_scheduled_messages((Utc::now() + Duration::seconds(5)).timestamp(), 10)
            .unwrap();
        assert_eq!(claimed_after_defer.len(), 1);
        assert_eq!(claimed_after_defer[0].attempts, 1);

        store
            .mark_scheduled_retry_or_failed(&due_item.id, "socket reconnecting", 3, 10)
            .unwrap();
        let pending_again = store.list_scheduled_messages(Some("pending"), 10).unwrap();
        assert_eq!(pending_again.len(), 1);
        assert_eq!(
            pending_again[0].last_error.as_deref(),
            Some("socket reconnecting")
        );

        let reclaimed = store
            .claim_due_scheduled_messages((now + Duration::seconds(20)).timestamp(), 10)
            .unwrap();
        assert_eq!(reclaimed.len(), 1);
        store
            .mark_scheduled_sent(&due_item.id, Some("wa-msg-99"))
            .unwrap();

        let sent = store.list_scheduled_messages(Some("sent"), 10).unwrap();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].sent_message_id.as_deref(), Some("wa-msg-99"));
    }
}

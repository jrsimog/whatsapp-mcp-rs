//! Durable SQLite WAL outbox for scheduled outbound WhatsApp messages.

use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

use super::SqliteMessageStore;
use super::types::ts_to_utc;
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

const SCHEDULED_SELECT_COLS: &str = r#"
    id,
    recipient,
    recipient_name,
    message,
    reply_to_message_id,
    mentions_json,
    send_at,
    created_at,
    status,
    attempts,
    sent_message_id,
    last_error
"#;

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
        conn.execute(
            r#"
            INSERT INTO scheduled_messages (
                id, recipient, recipient_name, message, reply_to_message_id,
                mentions_json, send_at, created_at, status, attempts, updated_at
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'pending', 0, ?8)
            "#,
            params![
                id,
                req.recipient,
                req.recipient_name,
                req.message,
                req.reply_to_message_id,
                mentions_json,
                req.send_at.timestamp(),
                now.timestamp(),
            ],
        )?;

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
        let conn = self.read_conn()?;
        let cap = limit.clamp(1, 200) as i64;
        let clean_status = status_filter
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"))
            .map(str::to_ascii_lowercase);

        if let Some(status) = clean_status {
            let sql = format!(
                "SELECT {SCHEDULED_SELECT_COLS} FROM scheduled_messages WHERE status = ?1 ORDER BY send_at ASC, created_at DESC LIMIT ?2"
            );
            let mut stmt = conn.prepare_cached(&sql)?;
            let rows = stmt.query_map(params![status, cap], map_scheduled_row)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(AppError::from)
        } else {
            let sql = format!(
                "SELECT {SCHEDULED_SELECT_COLS} FROM scheduled_messages ORDER BY CASE WHEN status = 'pending' THEN 0 ELSE 1 END, send_at ASC, created_at DESC LIMIT ?1"
            );
            let mut stmt = conn.prepare_cached(&sql)?;
            let rows = stmt.query_map([cap], map_scheduled_row)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(AppError::from)
        }
    }

    /// Fetches a single scheduled message by ID without mutating its status.
    pub fn get_scheduled_message(&self, id: &str) -> AppResult<Option<ScheduledMessageRecord>> {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let conn = self.read_conn()?;
        let fetch_sql =
            format!("SELECT {SCHEDULED_SELECT_COLS} FROM scheduled_messages WHERE id = ?1");
        conn.prepare_cached(&fetch_sql)?
            .query_row([trimmed], map_scheduled_row)
            .optional()
            .map_err(AppError::from)
    }

    /// Cancels a `pending` scheduled message by ID.
    pub fn cancel_scheduled_message(&self, id: &str) -> AppResult<ScheduledMessageRecord> {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return Err(AppError::Validation(
                "scheduled message id must not be empty".to_string(),
            ));
        }
        let conn = self.write_conn()?;
        let now = Utc::now().timestamp();
        let updated = conn.execute(
            "UPDATE scheduled_messages SET status = 'cancelled', updated_at = ?1 WHERE id = ?2 AND status = 'pending'",
            params![now, trimmed],
        )?;
        let fetch_sql =
            format!("SELECT {SCHEDULED_SELECT_COLS} FROM scheduled_messages WHERE id = ?1");
        let existing = conn
            .prepare_cached(&fetch_sql)?
            .query_row([trimmed], map_scheduled_row)
            .optional()?;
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
        let count = conn.execute(
            "UPDATE scheduled_messages SET status = 'pending', updated_at = ?1 WHERE status = 'sending'",
            [now],
        )?;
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
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let select_sql = format!(
            "SELECT {SCHEDULED_SELECT_COLS} FROM scheduled_messages WHERE status = 'pending' AND send_at <= ?1 ORDER BY send_at ASC LIMIT ?2"
        );
        let mut claimed = Vec::new();
        {
            let mut stmt = tx.prepare(&select_sql)?;
            let rows = stmt.query_map(params![now_ts, cap], map_scheduled_row)?;
            for item in rows {
                claimed.push(item?);
            }
        }
        for rec in &mut claimed {
            tx.execute(
                "UPDATE scheduled_messages SET status = 'sending', attempts = attempts + 1, updated_at = ?1 WHERE id = ?2",
                params![now_ts, rec.id],
            )?;
            rec.status = "sending".to_string();
            rec.attempts = rec.attempts.saturating_add(1);
        }
        tx.commit()?;
        Ok(claimed)
    }

    /// Marks a claimed scheduled message as successfully delivered.
    pub fn mark_scheduled_sent(&self, id: &str, sent_message_id: Option<&str>) -> AppResult<()> {
        let conn = self.write_conn()?;
        let now = Utc::now().timestamp();
        conn.execute(
            "UPDATE scheduled_messages SET status = 'sent', sent_message_id = ?1, last_error = NULL, updated_at = ?2 WHERE id = ?3",
            params![sent_message_id, now, id.trim()],
        )?;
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
        conn.execute(
            r#"
            UPDATE scheduled_messages
            SET status = 'pending',
                attempts = MAX(attempts - 1, 0),
                send_at = MAX(send_at, ?1),
                last_error = COALESCE(?2, last_error),
                updated_at = ?3
            WHERE id = ?4 AND status = 'sending'
            "#,
            params![next_due, note, now, id.trim()],
        )?;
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
        conn.execute(
            r#"
            UPDATE scheduled_messages
            SET status = CASE WHEN attempts >= ?1 THEN 'failed' ELSE 'pending' END,
                send_at = CASE WHEN attempts >= ?1 THEN send_at ELSE ?2 END,
                last_error = ?3,
                updated_at = ?4
            WHERE id = ?5
            "#,
            params![
                i64::from(max_attempts.max(1)),
                next_due,
                error_msg,
                now,
                id.trim()
            ],
        )?;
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

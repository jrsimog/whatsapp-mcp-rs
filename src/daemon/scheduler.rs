//! Resilient background worker dispatching due SQLite `scheduled_messages` entries
//! while honoring the outbound kill-switch, sliding-window rate limits, circuit breaker, and jitter.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use tokio::sync::watch;
use tracing::{info, warn};

use crate::domain::chat_lock::ChatLockHub;
use crate::domain::protocol::ConnectionStatus;
use crate::domain::security::SecurityPolicy;
use crate::ports::gateway::WhatsAppGateway;
use crate::storage::sqlite::SqliteMessageStore;

/// Spawns the background outbox dispatcher polling `scheduled_messages` every `poll_interval`.
pub fn spawn_scheduled_outbox_worker(
    store: SqliteMessageStore,
    gateway: Arc<dyn WhatsAppGateway>,
    security: SecurityPolicy,
    chat_lock: Arc<ChatLockHub>,
    poll_interval: Duration,
    mut shutdown_rx: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        match store.recover_interrupted_scheduled_messages() {
            Ok(n) if n > 0 => info!(recovered = n, "recovered interrupted scheduled messages"),
            Err(err) => warn!("failed recovering interrupted scheduled messages: {err}"),
            _ => {}
        }

        let mut ticker = tokio::time::interval(poll_interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = ticker.tick() => {
                    if security.read_only || security.is_kill_switch_enabled() {
                        continue;
                    }
                    if let Ok(h) = gateway.health().await
                        && h.protocol.status != ConnectionStatus::Connected
                    {
                        continue;
                    }
                    let due = match store.claim_due_scheduled_messages(Utc::now().timestamp(), 8) {
                        Ok(rows) => rows,
                        Err(err) => {
                            warn!("failed claiming due scheduled messages: {err}");
                            continue;
                        }
                    };
                    let mut due_iter = due.into_iter();
                    while let Some(item) = due_iter.next() {
                        if *shutdown_rx.borrow() {
                            let _ = store.defer_scheduled_without_attempt(&item.id, 1, None);
                            for rem in due_iter {
                                let _ = store.defer_scheduled_without_attempt(&rem.id, 1, None);
                            }
                            let _ = store.recover_interrupted_scheduled_messages();
                            return;
                        }
                        if security.read_only || security.is_kill_switch_enabled() {
                            let _ = store.defer_scheduled_without_attempt(&item.id, 5, None);
                            for rem in due_iter {
                                let _ = store.defer_scheduled_without_attempt(&rem.id, 5, None);
                            }
                            break;
                        }
                        if !chat_lock.is_unlocked()
                            && store.is_chat_locked(&item.recipient).unwrap_or(false)
                        {
                            let _ = store.defer_scheduled_without_attempt(
                                &item.id,
                                15,
                                Some("deferred: target chat is locked"),
                            );
                            continue;
                        }
                        let candidates = store.resolve_jid_equivalents(&item.recipient);
                        if let Err(err) = security.check_write_candidates(Some(&item.recipient), &candidates) {
                            let _ = store.mark_scheduled_retry_or_failed(&item.id, &err.to_string(), 1, 15);
                            continue;
                        }
                        let permit = match security.reserve_outbound_send() {
                            Ok(p) => p,
                            Err(err) => {
                                let _ = store.defer_scheduled_without_attempt(
                                    &item.id,
                                    15,
                                    Some(&err.to_string()),
                                );
                                for rem in due_iter {
                                    let _ = store.defer_scheduled_without_attempt(&rem.id, 2, None);
                                }
                                break;
                            }
                        };
                        if let Some(jitter) = security.compute_send_jitter() {
                            tokio::time::sleep(jitter).await;
                        }
                        match gateway
                            .send_text(
                                &item.recipient,
                                &item.message,
                                item.reply_to_message_id.as_deref(),
                                &item.mentions,
                                0,
                            )
                            .await
                        {
                            Ok(res) => {
                                permit.mark_succeeded();
                                let _ = store.mark_scheduled_sent(&item.id, res.message_id.as_deref());
                            }
                            Err(err) => {
                                permit.mark_gateway_failure();
                                let _ = store.mark_scheduled_retry_or_failed(&item.id, &err.to_string(), 3, 15);
                            }
                        }
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;
    use chrono::Duration as ChronoDuration;
    use tempfile::TempDir;

    use super::*;
    use crate::domain::models::{HealthResponse, SendResult, StoreStats};
    use crate::domain::protocol::{ProtocolHealth, VersionSource};
    use crate::domain::telemetry::UsageSummary;
    use crate::error::AppResult;
    use crate::storage::sqlite::EnqueueScheduledMessage;

    struct FakeSchedulerGateway {
        connected: std::sync::atomic::AtomicBool,
        sent: Mutex<Vec<(String, String)>>,
    }

    #[async_trait]
    impl WhatsAppGateway for FakeSchedulerGateway {
        async fn health(&self) -> AppResult<HealthResponse> {
            let ph = ProtocolHealth::new(VersionSource::AutoSwJs);
            if self.connected.load(std::sync::atomic::Ordering::Acquire) {
                ph.mark_connected(Some("15550000000@s.whatsapp.net".to_string()), false);
            }
            Ok(HealthResponse {
                protocol: ph.snapshot(),
                store: StoreStats {
                    chats: 0,
                    messages: 0,
                    contacts: 0,
                    lid_mappings: 0,
                    reactions: 0,
                },
                update_status: None,
                outbound_safety: None,
            })
        }

        async fn usage_stats(&self, _window_hours: u64) -> AppResult<UsageSummary> {
            unreachable!()
        }

        async fn send_text(
            &self,
            recipient: &str,
            message: &str,
            _reply_to_message_id: Option<&str>,
            _mentions: &[String],
            _typing_seconds: u8,
        ) -> AppResult<SendResult> {
            self.sent
                .lock()
                .unwrap()
                .push((recipient.to_string(), message.to_string()));
            Ok(SendResult {
                success: true,
                message_id: Some("sched-msg-1".to_string()),
                recipient: recipient.to_string(),
                message: "ok".to_string(),
            })
        }

        async fn send_file(
            &self,
            _recipient: &str,
            _media_path: &str,
            _caption: Option<&str>,
        ) -> AppResult<SendResult> {
            unreachable!()
        }

        async fn send_audio(&self, _recipient: &str, _media_path: &str) -> AppResult<SendResult> {
            unreachable!()
        }

        async fn send_poll(
            &self,
            _recipient: &str,
            _question: &str,
            _options: &[String],
            _selectable_count: u32,
        ) -> AppResult<SendResult> {
            unreachable!()
        }

        async fn download_media(
            &self,
            _message_id: &str,
            _chat_jid: &str,
            _transcribe: bool,
        ) -> AppResult<crate::domain::models::DownloadResult> {
            unreachable!()
        }

        async fn react_message(
            &self,
            _chat_jid: &str,
            _message_id: &str,
            _emoji: &str,
            _sender_jid: Option<&str>,
            _from_me: bool,
        ) -> AppResult<crate::domain::models::ActionResult> {
            unreachable!()
        }

        async fn edit_message(
            &self,
            _chat_jid: &str,
            _message_id: &str,
            _new_text: &str,
        ) -> AppResult<crate::domain::models::ActionResult> {
            unreachable!()
        }

        async fn delete_message(
            &self,
            _chat_jid: &str,
            _message_id: &str,
            _admin_sender_jid: Option<&str>,
        ) -> AppResult<crate::domain::models::ActionResult> {
            unreachable!()
        }

        async fn forward_message(
            &self,
            _source_chat_jid: &str,
            _message_id: &str,
            _target_recipient: &str,
        ) -> AppResult<SendResult> {
            unreachable!()
        }

        async fn mark_read(
            &self,
            _chat_jid: &str,
            _message_ids: &[String],
            _sender_jid: Option<&str>,
        ) -> AppResult<crate::domain::models::ActionResult> {
            unreachable!()
        }

        async fn fetch_history(
            &self,
            _chat_jid: &str,
            _count: u32,
        ) -> AppResult<crate::domain::models::ActionResult> {
            unreachable!()
        }

        async fn list_groups(&self) -> AppResult<Vec<crate::domain::models::GroupInfo>> {
            Ok(Vec::new())
        }
    }

    #[tokio::test]
    async fn outbox_worker_pauses_under_kill_switch_and_delivers_when_cleared() {
        let dir = TempDir::new().unwrap();
        let store = SqliteMessageStore::open(&dir.path().join("messages.db")).unwrap();
        let rec = store
            .enqueue_scheduled_message(EnqueueScheduledMessage {
                recipient: "15550009999@s.whatsapp.net",
                recipient_name: Some("Contacto"),
                message: "recordatorio",
                reply_to_message_id: None,
                mentions: &[],
                send_at: Utc::now() - ChronoDuration::seconds(5),
            })
            .unwrap();

        let gw = Arc::new(FakeSchedulerGateway {
            connected: std::sync::atomic::AtomicBool::new(false),
            sent: Mutex::new(Vec::new()),
        });
        let policy = SecurityPolicy::default().with_kill_switch(true);
        let chat_lock = Arc::new(ChatLockHub::new());
        let (tx, rx) = watch::channel(false);
        let handle = spawn_scheduled_outbox_worker(
            store.clone(),
            gw.clone(),
            policy.clone(),
            chat_lock,
            Duration::from_millis(25),
            rx,
        );

        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(gw.sent.lock().unwrap().is_empty());

        let _ = policy.set_kill_switch(false);
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(gw.sent.lock().unwrap().is_empty());
        let still_pending = store.list_scheduled_messages(Some("pending"), 10).unwrap();
        assert_eq!(still_pending[0].attempts, 0);

        gw.connected
            .store(true, std::sync::atomic::Ordering::Release);
        tokio::time::sleep(Duration::from_millis(80)).await;

        let _ = tx.send(true);
        handle.await.unwrap();

        let sent = gw.sent.lock().unwrap().clone();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].1, "recordatorio");

        let rows = store.list_scheduled_messages(Some("sent"), 10).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, rec.id);
        assert_eq!(rows[0].sent_message_id.as_deref(), Some("sched-msg-1"));
    }

    #[tokio::test]
    async fn outbox_worker_defers_remaining_batch_on_rate_limit_and_honors_chat_lock() {
        let dir = TempDir::new().unwrap();
        let store = SqliteMessageStore::open(&dir.path().join("messages.db")).unwrap();
        let locked_jid = "15550007777@s.whatsapp.net";
        store.set_chat_locked(locked_jid, true).unwrap();

        let now = Utc::now();
        let locked_rec = store
            .enqueue_scheduled_message(EnqueueScheduledMessage {
                recipient: locked_jid,
                recipient_name: Some("Privado"),
                message: "no enviar bloqueado",
                reply_to_message_id: None,
                mentions: &[],
                send_at: now - ChronoDuration::seconds(20),
            })
            .unwrap();
        let first_rec = store
            .enqueue_scheduled_message(EnqueueScheduledMessage {
                recipient: "15550001001@s.whatsapp.net",
                recipient_name: Some("Uno"),
                message: "primero permitido",
                reply_to_message_id: None,
                mentions: &[],
                send_at: now - ChronoDuration::seconds(15),
            })
            .unwrap();
        let second_rec = store
            .enqueue_scheduled_message(EnqueueScheduledMessage {
                recipient: "15550001002@s.whatsapp.net",
                recipient_name: Some("Dos"),
                message: "segundo limitado",
                reply_to_message_id: None,
                mentions: &[],
                send_at: now - ChronoDuration::seconds(10),
            })
            .unwrap();
        let third_rec = store
            .enqueue_scheduled_message(EnqueueScheduledMessage {
                recipient: "15550001003@s.whatsapp.net",
                recipient_name: Some("Tres"),
                message: "tercero liberado",
                reply_to_message_id: None,
                mentions: &[],
                send_at: now - ChronoDuration::seconds(5),
            })
            .unwrap();

        let gw = Arc::new(FakeSchedulerGateway {
            connected: std::sync::atomic::AtomicBool::new(true),
            sent: Mutex::new(Vec::new()),
        });
        let policy = SecurityPolicy::default().with_max_sends_per_minute(Some(1));
        let chat_lock = Arc::new(ChatLockHub::new());
        let (tx, rx) = watch::channel(false);
        let handle = spawn_scheduled_outbox_worker(
            store.clone(),
            gw.clone(),
            policy,
            chat_lock,
            Duration::from_millis(25),
            rx,
        );

        tokio::time::sleep(Duration::from_millis(90)).await;
        let _ = tx.send(true);
        handle.await.unwrap();

        let sent = gw.sent.lock().unwrap().clone();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].1, "primero permitido");

        let stuck_sending = store.list_scheduled_messages(Some("sending"), 10).unwrap();
        assert!(stuck_sending.is_empty());

        let first_state = store.get_scheduled_message(&first_rec.id).unwrap().unwrap();
        assert_eq!(first_state.status, "sent");
        assert_eq!(first_state.attempts, 1);

        let locked_state = store
            .get_scheduled_message(&locked_rec.id)
            .unwrap()
            .unwrap();
        assert_eq!(locked_state.status, "pending");
        assert_eq!(locked_state.attempts, 0);
        assert_eq!(
            locked_state.last_error.as_deref(),
            Some("deferred: target chat is locked")
        );

        let second_state = store
            .get_scheduled_message(&second_rec.id)
            .unwrap()
            .unwrap();
        assert_eq!(second_state.status, "pending");
        assert_eq!(second_state.attempts, 0);

        let third_state = store.get_scheduled_message(&third_rec.id).unwrap().unwrap();
        assert_eq!(third_state.status, "pending");
        assert_eq!(third_state.attempts, 0);

        let cancelled = store.cancel_scheduled_message(&third_rec.id).unwrap();
        assert_eq!(cancelled.status, "cancelled");
    }
}

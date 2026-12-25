//! Resilient background worker dispatching due SQLite `scheduled_messages` entries
//! while honoring the outbound kill-switch, sliding-window rate limits, circuit breaker, and jitter.

use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use tokio::sync::watch;
use tracing::{info, warn};

use crate::domain::chat_lock::ChatLockHub;
use crate::domain::models::ScheduledMessageRecord;
use crate::domain::protocol::ConnectionStatus;
use crate::domain::security::SecurityPolicy;
use crate::domain::telemetry::AuditLogger;
use crate::ports::gateway::WhatsAppGateway;
use crate::storage::sqlite::SqliteMessageStore;

const DEFER_SHUTDOWN_SECS: i64 = 1;
const DEFER_RATE_BATCH_SECS: i64 = 2;
const DEFER_PAUSED_SECS: i64 = 5;
const DEFER_LOCKED_OR_LIMIT_SECS: i64 = 15;
const MAX_RETRY_ATTEMPTS: u32 = 3;
const RETRY_DELAY_SECS: i64 = 15;
const CLAIM_BATCH_LIMIT: usize = 8;

#[derive(Clone)]
struct OutboxWorkerCtx {
    store: SqliteMessageStore,
    gateway: Arc<dyn WhatsAppGateway>,
    security: SecurityPolicy,
    chat_lock: Arc<ChatLockHub>,
    audit: Option<Arc<AuditLogger>>,
}

enum PrecheckOutcome {
    Proceed,
    Paused,
    Locked,
    WriteDenied(String),
}

enum ItemAction {
    Continue,
    BreakBatch,
    Shutdown,
}

/// Spawns the background outbox dispatcher polling `scheduled_messages` without audit logging.
pub fn spawn_scheduled_outbox_worker(
    store: SqliteMessageStore,
    gateway: Arc<dyn WhatsAppGateway>,
    security: SecurityPolicy,
    chat_lock: Arc<ChatLockHub>,
    poll_interval: Duration,
    shutdown_rx: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    spawn_scheduled_outbox_worker_with_audit(
        store,
        gateway,
        security,
        chat_lock,
        None,
        poll_interval,
        shutdown_rx,
    )
}

/// Spawns the background outbox dispatcher polling `scheduled_messages` with optional audit logging.
pub fn spawn_scheduled_outbox_worker_with_audit(
    store: SqliteMessageStore,
    gateway: Arc<dyn WhatsAppGateway>,
    security: SecurityPolicy,
    chat_lock: Arc<ChatLockHub>,
    audit: Option<Arc<AuditLogger>>,
    poll_interval: Duration,
    mut shutdown_rx: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    let ctx = OutboxWorkerCtx {
        store,
        gateway,
        security,
        chat_lock,
        audit,
    };
    tokio::spawn(async move {
        recover_interrupted(&ctx.store).await;
        let mut ticker = tokio::time::interval(poll_interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = ticker.tick() => {
                    if process_due_tick(&ctx, &mut shutdown_rx).await {
                        break;
                    }
                }
            }
        }
    })
}

async fn process_due_tick(ctx: &OutboxWorkerCtx, shutdown_rx: &mut watch::Receiver<bool>) -> bool {
    if ctx.security.read_only || ctx.security.is_kill_switch_enabled() {
        return false;
    }
    if !is_gateway_connected(&ctx.gateway).await {
        return false;
    }
    let due = match claim_due_blocking(&ctx.store, Utc::now().timestamp(), CLAIM_BATCH_LIMIT).await
    {
        Ok(rows) => rows,
        Err(err) => {
            warn!("failed claiming due scheduled messages: {err}");
            return false;
        }
    };
    let mut due_iter = due.into_iter();
    while let Some(item) = due_iter.next() {
        match dispatch_single_item(ctx, item, &mut due_iter, shutdown_rx).await {
            ItemAction::Continue => {}
            ItemAction::BreakBatch => return false,
            ItemAction::Shutdown => return true,
        }
    }
    false
}

async fn dispatch_single_item(
    ctx: &OutboxWorkerCtx,
    item: ScheduledMessageRecord,
    due_iter: &mut std::vec::IntoIter<ScheduledMessageRecord>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> ItemAction {
    if *shutdown_rx.borrow() {
        let mut ids = vec![item.id];
        ids.extend(due_iter.map(|rem| rem.id));
        defer_ids(&ctx.store, ids, DEFER_SHUTDOWN_SECS, None).await;
        recover_interrupted(&ctx.store).await;
        return ItemAction::Shutdown;
    }
    let start = Instant::now();
    if let Some(action) = handle_precheck(ctx, &item, due_iter, start, false).await {
        return action;
    }
    let permit = match ctx.security.reserve_outbound_send() {
        Ok(p) => p,
        Err(err) => {
            defer_ids(
                &ctx.store,
                vec![item.id],
                DEFER_LOCKED_OR_LIMIT_SECS,
                Some(err.to_string()),
            )
            .await;
            let rem_ids: Vec<String> = due_iter.map(|rem| rem.id).collect();
            defer_ids(&ctx.store, rem_ids, DEFER_RATE_BATCH_SECS, None).await;
            return ItemAction::BreakBatch;
        }
    };
    if let Some(jitter) = ctx.security.compute_send_jitter() {
        if sleep_jitter_cancellable(jitter, shutdown_rx).await {
            drop(permit);
            let mut ids = vec![item.id];
            ids.extend(due_iter.map(|rem| rem.id));
            defer_ids(&ctx.store, ids, DEFER_SHUTDOWN_SECS, None).await;
            recover_interrupted(&ctx.store).await;
            return ItemAction::Shutdown;
        }
        if let Some(action) = handle_precheck(ctx, &item, due_iter, start, true).await {
            drop(permit);
            return action;
        }
    }
    send_claimed_item(ctx, item, permit, start).await;
    ItemAction::Continue
}

async fn handle_precheck(
    ctx: &OutboxWorkerCtx,
    item: &ScheduledMessageRecord,
    due_iter: &mut std::vec::IntoIter<ScheduledMessageRecord>,
    start: Instant,
    post_jitter: bool,
) -> Option<ItemAction> {
    match precheck_item(ctx, &item.recipient).await {
        PrecheckOutcome::Proceed => None,
        PrecheckOutcome::Paused => {
            let mut ids = vec![item.id.clone()];
            ids.extend(due_iter.map(|rem| rem.id));
            defer_ids(&ctx.store, ids, DEFER_PAUSED_SECS, None).await;
            Some(ItemAction::BreakBatch)
        }
        PrecheckOutcome::Locked => {
            let note = Some("deferred: target chat is locked".to_string());
            defer_ids(
                &ctx.store,
                vec![item.id.clone()],
                DEFER_LOCKED_OR_LIMIT_SECS,
                note,
            )
            .await;
            Some(ItemAction::Continue)
        }
        PrecheckOutcome::WriteDenied(msg) => {
            let (id, err_msg) = (item.id.clone(), msg.clone());
            if post_jitter {
                let note = Some(format!("deferred: {msg}"));
                defer_ids(&ctx.store, vec![id], DEFER_LOCKED_OR_LIMIT_SECS, note).await;
                log_audit(
                    ctx.audit.as_ref(),
                    &item.recipient,
                    start,
                    "deferred",
                    Some(&msg),
                );
            } else {
                let op = move |s: SqliteMessageStore| {
                    s.mark_scheduled_retry_or_failed(&id, &err_msg, 1, RETRY_DELAY_SECS)
                };
                run_store_unit(&ctx.store, "mark_scheduled_retry_or_failed", op).await;
                log_audit(
                    ctx.audit.as_ref(),
                    &item.recipient,
                    start,
                    "error",
                    Some(&msg),
                );
            }
            Some(ItemAction::Continue)
        }
    }
}

async fn send_claimed_item(
    ctx: &OutboxWorkerCtx,
    item: ScheduledMessageRecord,
    permit: crate::domain::security::OutboundSendPermit,
    start: Instant,
) {
    let store = ctx.store.clone();
    let check_id = item.id.clone();
    let still_sending =
        tokio::task::spawn_blocking(move || store.is_scheduled_message_sending(&check_id))
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(false);
    if !still_sending {
        drop(permit);
        return;
    }
    let result = ctx
        .gateway
        .send_text(
            &item.recipient,
            &item.message,
            item.reply_to_message_id.as_deref(),
            &item.mentions,
            0,
        )
        .await;
    match result {
        Ok(res) => {
            permit.mark_succeeded();
            let detail = res.message_id.clone();
            let (id, sent_id) = (item.id, res.message_id);
            let op = move |s: SqliteMessageStore| s.mark_scheduled_sent(&id, sent_id.as_deref());
            run_store_unit(&ctx.store, "mark_scheduled_sent", op).await;
            log_audit(
                ctx.audit.as_ref(),
                &item.recipient,
                start,
                "ok",
                detail.as_deref(),
            );
        }
        Err(err) => {
            permit.mark_gateway_failure();
            let msg = err.to_string();
            let (id, err_copy) = (item.id, msg.clone());
            let op = move |s: SqliteMessageStore| {
                s.mark_scheduled_retry_or_failed(
                    &id,
                    &err_copy,
                    MAX_RETRY_ATTEMPTS,
                    RETRY_DELAY_SECS,
                )
            };
            run_store_unit(&ctx.store, "mark_scheduled_retry_or_failed", op).await;
            log_audit(
                ctx.audit.as_ref(),
                &item.recipient,
                start,
                "error",
                Some(&msg),
            );
        }
    }
}

async fn precheck_item(ctx: &OutboxWorkerCtx, recipient: &str) -> PrecheckOutcome {
    if ctx.security.read_only || ctx.security.is_kill_switch_enabled() {
        return PrecheckOutcome::Paused;
    }
    let store = ctx.store.clone();
    let target = recipient.to_string();
    let unlocked = ctx.chat_lock.is_unlocked();
    let pair = tokio::task::spawn_blocking(move || {
        let is_locked = !unlocked && store.is_chat_locked(&target).unwrap_or(true);
        let candidates = store.resolve_jid_equivalents(&target);
        (is_locked, candidates)
    })
    .await;
    let Ok((locked, candidates)) = pair else {
        warn!("scheduled precheck task failed for {recipient}");
        return PrecheckOutcome::Locked;
    };
    if locked {
        return PrecheckOutcome::Locked;
    }
    match ctx
        .security
        .check_write_candidates(Some(recipient), &candidates)
    {
        Ok(()) => PrecheckOutcome::Proceed,
        Err(err) => PrecheckOutcome::WriteDenied(err.to_string()),
    }
}

async fn is_gateway_connected(gateway: &Arc<dyn WhatsAppGateway>) -> bool {
    match gateway.health().await {
        Ok(h) => h.protocol.status == ConnectionStatus::Connected,
        Err(err) => {
            warn!("skipping scheduled outbox tick: gateway health check failed: {err}");
            false
        }
    }
}

async fn sleep_jitter_cancellable(
    jitter: Duration,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> bool {
    let sleep = tokio::time::sleep(jitter);
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    return true;
                }
            }
            _ = &mut sleep => return false,
        }
    }
}

async fn recover_interrupted(store: &SqliteMessageStore) {
    let store = store.clone();
    match tokio::task::spawn_blocking(move || store.recover_interrupted_scheduled_messages()).await
    {
        Ok(Ok(n)) if n > 0 => info!(recovered = n, "recovered interrupted scheduled messages"),
        Ok(Err(err)) => warn!("failed recovering interrupted scheduled messages: {err}"),
        Err(err) => warn!("scheduled recovery task panicked: {err}"),
        Ok(Ok(_)) => {}
    }
}

async fn claim_due_blocking(
    store: &SqliteMessageStore,
    now_ts: i64,
    batch_limit: usize,
) -> Result<Vec<ScheduledMessageRecord>, String> {
    let store = store.clone();
    tokio::task::spawn_blocking(move || store.claim_due_scheduled_messages(now_ts, batch_limit))
        .await
        .map_err(|err| format!("claim task failed: {err}"))?
        .map_err(|err| err.to_string())
}

async fn defer_ids(
    store: &SqliteMessageStore,
    ids: Vec<String>,
    defer_secs: i64,
    note: Option<String>,
) {
    if ids.is_empty() {
        return;
    }
    let store = store.clone();
    if let Err(err) = tokio::task::spawn_blocking(move || {
        for id in ids {
            if let Err(e) = store.defer_scheduled_without_attempt(&id, defer_secs, note.as_deref())
            {
                warn!(scheduled_id = %id, "failed deferring scheduled message: {e}");
            }
        }
    })
    .await
    {
        warn!("scheduled defer task failed: {err}");
    }
}

async fn run_store_unit<F>(store: &SqliteMessageStore, op_name: &'static str, op: F)
where
    F: FnOnce(SqliteMessageStore) -> crate::error::AppResult<()> + Send + 'static,
{
    let store = store.clone();
    match tokio::task::spawn_blocking(move || op(store)).await {
        Ok(Ok(())) => {}
        Ok(Err(err)) => warn!(op = op_name, "scheduled store update failed: {err}"),
        Err(err) => warn!(op = op_name, "scheduled store task failed: {err}"),
    }
}

fn log_audit(
    audit: Option<&Arc<AuditLogger>>,
    target: &str,
    start: Instant,
    outcome: &str,
    detail: Option<&str>,
) {
    let Some(logger) = audit else {
        return;
    };
    let latency_ms = start.elapsed().as_secs_f64() * 1000.0;
    if let Err(err) = logger.log(
        "scheduled-outbox",
        "send_scheduled_message",
        Some(target),
        outcome,
        latency_ms,
        detail,
    ) {
        warn!("failed writing scheduled outbox audit entry: {err}");
    }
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

//! Resilient session supervisor driving `whatsapp-rust` reconnects, relinks, and teardown.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use tokio::process::Command;
use tokio::sync::watch;
use tracing::{error, info, warn};
use whatsapp_rust::PqSignalPolicy;
use whatsapp_rust::bot::{Bot, BotRunOutcome};
use whatsapp_rust::http::UreqHttpClient;
use whatsapp_rust::prelude::{EventKind, RunCompletionReason, SqliteStore, TokioRuntime};
use whatsapp_rust::transport::TokioWebSocketTransportFactory;
use whatsapp_rust::wacore::pair_code::PairCodeOptions;
use whatsapp_rust::wacore::store::DevicePropsOverride;

use super::NativeWhatsAppAdapter;
use super::events::{ProtocolEventContext, handle_protocol_event};
use super::retry_backend::SelfChatRetryBackend;
use crate::domain::protocol::{BackoffPolicy, ConnectionStatus, DevicePlatform, WaVersion};
use crate::domain::security::{SecurityPolicy, SessionFileLock, enforce_private_file};
use crate::error::{AppError, AppResult};

const WATCHED_EVENT_KINDS: &[EventKind] = &[
    EventKind::Connected,
    EventKind::Disconnected,
    EventKind::ClientOutdated,
    EventKind::LoggedOut,
    EventKind::TemporaryBan,
    EventKind::StreamReplaced,
    EventKind::ConnectFailure,
    EventKind::PairingQrCode,
    EventKind::PairingQrCodesExhausted,
    EventKind::PairingCode,
    EventKind::PairSuccess,
    EventKind::Messages,
    EventKind::HistorySync,
    EventKind::Receipt,
    EventKind::MarkChatAsReadUpdate,
    EventKind::ArchiveUpdate,
    EventKind::PinUpdate,
    EventKind::MuteUpdate,
    EventKind::LockChatUpdate,
    EventKind::StarUpdate,
    EventKind::DeleteChatUpdate,
    EventKind::ClearChatUpdate,
    EventKind::DeleteMessageForMeUpdate,
    EventKind::IncomingCall,
    EventKind::MissedCall,
    EventKind::CallEndedElsewhere,
    EventKind::ContactUpdated,
    EventKind::ContactUpdate,
    EventKind::GroupUpdate,
];

impl NativeWhatsAppAdapter {
    /// Runs the native `whatsapp-rust` bot in a supervised loop until shutdown or terminal state.
    pub async fn run_supervisor(&self, shutdown_rx: watch::Receiver<bool>) -> AppResult<()> {
        let lock = SessionFileLock::acquire(&self.config.store_dir)?;
        self.run_supervisor_with_lock(shutdown_rx, lock).await
    }

    /// Runs the supervised loop while holding a pre-acquired exclusive [`SessionFileLock`].
    pub async fn run_supervisor_with_lock(
        &self,
        mut shutdown_rx: watch::Receiver<bool>,
        _session_lock: SessionFileLock,
    ) -> AppResult<()> {
        let mut relink_rx = self.relink_tx.subscribe();
        let mut seen_relink = *relink_rx.borrow();
        let backoff = BackoffPolicy::default();
        let mut attempt: u32 = 0;

        loop {
            if *shutdown_rx.borrow() {
                break;
            }
            let outcome = self
                .run_single_session(&mut shutdown_rx, &mut relink_rx)
                .await;
            if self.consume_relink_request(&relink_rx, &mut seen_relink) {
                attempt = 0;
                continue;
            }
            if !self.handle_session_outcome(outcome, &mut attempt, &backoff) {
                if self.health.snapshot().status == ConnectionStatus::LoggedOut {
                    notify_desktop_logged_out();
                    if self
                        .wait_logged_out_or_relink(
                            &mut shutdown_rx,
                            &mut relink_rx,
                            &mut seen_relink,
                        )
                        .await
                    {
                        attempt = 0;
                        continue;
                    }
                }
                break;
            }
            if self
                .sleep_or_interrupt(
                    backoff.delay_for(attempt),
                    &mut attempt,
                    &mut shutdown_rx,
                    &mut relink_rx,
                    &mut seen_relink,
                )
                .await
            {
                break;
            }
        }

        self.clear_active_calls();
        if let Some(client) = self.take_client() {
            log_shutdown_report(client.shutdown().await);
        }
        Ok(())
    }

    fn consume_relink_request(
        &self,
        relink_rx: &watch::Receiver<u64>,
        seen_relink: &mut u64,
    ) -> bool {
        let latest = *relink_rx.borrow();
        if latest == *seen_relink {
            return false;
        }
        *seen_relink = latest;
        info!("in-process relink requested; clearing session.db* and restarting pairing");
        self.clear_active_calls();
        remove_session_db_files(&self.config.session_db_path());
        self.pairing.reset_for_relink();
        self.health.mark_awaiting_qr();
        true
    }

    fn handle_session_outcome(
        &self,
        outcome: AppResult<bool>,
        attempt: &mut u32,
        backoff: &BackoffPolicy,
    ) -> bool {
        match outcome {
            Ok(true) => return false,
            Ok(false) => *attempt = 0,
            Err(err) => {
                self.health.mark_reconnecting(err.to_string());
                warn!("whatsapp supervisor session ended with error: {err}");
            }
        }
        let status = self.health.snapshot().status;
        if !backoff.should_reconnect(status) {
            error!(
                status = ?status,
                hint = ?self.health.snapshot().remediation_hint,
                "stopping automatic reconnect due to terminal protocol status"
            );
            return false;
        }
        true
    }

    async fn wait_logged_out_or_relink(
        &self,
        shutdown_rx: &mut watch::Receiver<bool>,
        relink_rx: &mut watch::Receiver<u64>,
        seen_relink: &mut u64,
    ) -> bool {
        info!(
            "waiting for in-process relink (POST /api/auth/relink or relink_session) or shutdown"
        );
        tokio::select! {
            _ = relink_rx.changed() => self.consume_relink_request(relink_rx, seen_relink),
            _ = shutdown_rx.changed() => {
                let _stop = *shutdown_rx.borrow();
                false
            }
        }
    }

    async fn sleep_or_interrupt(
        &self,
        delay: std::time::Duration,
        attempt: &mut u32,
        shutdown_rx: &mut watch::Receiver<bool>,
        relink_rx: &mut watch::Receiver<u64>,
        seen_relink: &mut u64,
    ) -> bool {
        let current_attempt = *attempt;
        *attempt = attempt.saturating_add(1);
        info!(
            attempt = current_attempt,
            delay_secs = delay.as_secs(),
            "scheduling whatsapp reconnect"
        );
        tokio::select! {
            _ = tokio::time::sleep(delay) => false,
            _ = relink_rx.changed() => {
                if self.consume_relink_request(relink_rx, seen_relink) {
                    *attempt = 0;
                }
                false
            }
            _ = shutdown_rx.changed() => *shutdown_rx.borrow(),
        }
    }

    async fn run_single_session(
        &self,
        shutdown_rx: &mut watch::Receiver<bool>,
        relink_rx: &mut watch::Receiver<u64>,
    ) -> AppResult<bool> {
        crate::domain::security::enforce_private_dir(&self.config.store_dir)?;
        self.prune_media_if_enabled().await;
        let backend = self.prepare_session_backend().await?;
        let event_ctx = self.build_event_context();
        let bot = self.build_bot(backend, event_ctx).await?;

        let client = bot.client();
        client.set_pq_signal_policy(PqSignalPolicy::FollowServer);
        self.set_client(Some(client.clone()));
        let mut handle = bot.spawn();

        let should_stop = tokio::select! {
            outcome = &mut handle => map_bot_outcome(outcome),
            _ = relink_rx.changed() => {
                log_shutdown_report(client.shutdown().await);
                log_bot_shutdown_report(handle.shutdown().await);
                false
            }
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    log_shutdown_report(client.shutdown().await);
                    log_bot_shutdown_report(handle.shutdown().await);
                    true
                } else {
                    false
                }
            }
        };

        self.clear_active_calls();
        self.set_client(None);
        Ok(should_stop)
    }

    async fn prune_media_if_enabled(&self) {
        if self.config.media_retention_days == 0 {
            return;
        }
        let media_dir = self.config.media_dir();
        let retention_days = self.config.media_retention_days;
        if let Ok(Ok(pruned)) = tokio::task::spawn_blocking(move || {
            crate::domain::security::prune_expired_media_files(&media_dir, retention_days)
        })
        .await
            && pruned > 0
        {
            info!(
                pruned,
                retention_days, "pruned expired downloaded media files"
            );
        }
    }

    async fn prepare_session_backend(&self) -> AppResult<SelfChatRetryBackend> {
        let session_path = self.config.session_db_path();
        let session_path_str = session_path
            .to_str()
            .ok_or_else(|| AppError::Validation("invalid UTF-8 session db path".to_string()))?;

        let raw_backend = SqliteStore::open(session_path_str)
            .await
            .map_err(|e| AppError::Storage(format!("failed opening session store: {e}")))?;
        enforce_private_file(&session_path)?;
        let backend = SelfChatRetryBackend::new(raw_backend).await;
        match self.store.sync_lid_mappings_from_session_db(&session_path) {
            Ok(n) if n > 0 => info!(count = n, "synchronized LID mappings from session.db"),
            Err(err) => warn!("failed initial LID sync from session.db: {err}"),
            _ => {}
        }
        Ok(backend)
    }

    fn build_event_context(&self) -> Arc<ProtocolEventContext> {
        let raw_webhooks = match self.webhooks.read() {
            Ok(g) => g.clone(),
            Err(p) => p.into_inner().clone(),
        };
        let (webhooks, webhook_policy) = match SecurityPolicy::new(
            false,
            self.config.allow_recipients.as_deref(),
        )
        .and_then(|p| p.with_allowed_chats(self.config.allow_chats.as_deref()))
        {
            Ok(policy) => (raw_webhooks, Some(policy)),
            Err(err) => {
                warn!(%err, "failed building webhook security policy; disabling webhooks (fail-closed)");
                (None, None)
            }
        };
        let attached_policy = match self.security_policy.read() {
            Ok(g) => g.clone(),
            Err(p) => p.into_inner().clone(),
        };
        let security_policy = attached_policy.or_else(|| webhook_policy.clone());
        Arc::new(ProtocolEventContext {
            health: self.health.clone(),
            store: self.store.clone(),
            pairing: self.pairing.clone(),
            qr_mode: self.config.qr_mode,
            browser: self.config.browser,
            browser_bin: self.config.browser_bin.clone(),
            browser_base_url: self.config.local_browser_base_url(),
            session_db_path: self.config.session_db_path(),
            stealth_presence: self.config.stealth_presence,
            auto_reject_calls: self.config.auto_reject_calls,
            chat_lock: self.chat_lock.clone(),
            security_policy,
            active_calls: self.active_calls.clone(),
            qr_visible: AtomicBool::new(false),
            webhooks,
            webhook_policy,
        })
    }

    async fn build_bot(
        &self,
        backend: SelfChatRetryBackend,
        event_ctx: Arc<ProtocolEventContext>,
    ) -> AppResult<Bot> {
        let platform = DevicePlatform::parse(&self.config.device_platform)?;
        let device_props = DevicePropsOverride::new()
            .with_os(self.config.device_name.clone())
            .with_platform_type(platform.to_wa_platform_type());

        let mut builder = Bot::builder()
            .with_backend(backend)
            .with_transport_factory(TokioWebSocketTransportFactory::new())
            .with_http_client(UreqHttpClient::new())
            .with_runtime(TokioRuntime)
            .with_device_props(device_props);

        if let Some(raw_version) = self.config.wa_version.as_deref() {
            let parsed = WaVersion::parse(raw_version)?;
            builder = builder.with_version(parsed.as_tuple());
            info!(version = %raw_version, "using pinned WA_VERSION override");
        }
        if let Some(ref phone) = self.config.pair_phone {
            let digits: String = phone.chars().filter(|c| c.is_ascii_digit()).collect();
            if digits.len() < 7 {
                return Err(AppError::Validation(format!(
                    "invalid --pair-phone value '{phone}'"
                )));
            }
            builder = builder.with_pair_code(PairCodeOptions {
                phone_number: digits,
                ..Default::default()
            });
        }
        builder = builder.on_event_for(WATCHED_EVENT_KINDS, move |event, client| {
            let ctx = event_ctx.clone();
            async move {
                handle_protocol_event(&event, &client, &ctx).await;
            }
        });
        builder
            .build()
            .await
            .map_err(|e| AppError::Protocol(format!("failed building whatsapp bot: {e}")))
    }
}

fn log_shutdown_report(report: whatsapp_rust::ShutdownReport) {
    if !report.is_clean() {
        warn!(
            ?report,
            "whatsapp client shutdown completed with pending drains or errors"
        );
    }
}

fn log_bot_shutdown_report(report: whatsapp_rust::bot::BotShutdownReport) {
    if !report.is_clean() {
        warn!(
            ?report,
            "whatsapp bot shutdown completed with pending drains or errors"
        );
    }
}

fn map_bot_outcome(outcome: BotRunOutcome) -> bool {
    match outcome {
        BotRunOutcome::Completed(RunCompletionReason::ShutdownRequested) => true,
        BotRunOutcome::Completed(RunCompletionReason::AutoReconnectDisabled {
            protocol_error,
            ..
        }) => {
            warn!(?protocol_error, "whatsapp auto-reconnect disabled");
            false
        }
        BotRunOutcome::Completed(other) => {
            warn!(?other, "whatsapp run completed unexpectedly");
            false
        }
        BotRunOutcome::AbortRequested => true,
        BotRunOutcome::Unobserved => false,
        _ => false,
    }
}

pub(super) fn remove_session_db_files(session_db_path: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let mut os = session_db_path.as_os_str().to_os_string();
        os.push(suffix);
        let target = PathBuf::from(os);
        if target.exists()
            && let Err(err) = std::fs::remove_file(&target)
            && err.kind() != ErrorKind::NotFound
        {
            warn!(path = %target.display(), %err, "failed removing session database file");
        }
    }
}

pub(super) fn notify_desktop_logged_out() {
    tokio::spawn(async {
        if let Err(err) = Command::new("notify-send")
            .args([
                "-u",
                "critical",
                "whatsapp-mcp-rs",
                "WhatsApp session logged out (DeviceRemoved). Trigger relink_session or POST /api/auth/relink to scan a fresh QR.",
            ])
            .status()
            .await
        {
            warn!(%err, "failed sending desktop logout notification");
        }
    });
}

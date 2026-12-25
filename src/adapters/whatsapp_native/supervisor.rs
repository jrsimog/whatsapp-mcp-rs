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
use crate::domain::protocol::{BackoffPolicy, DevicePlatform, WaVersion};
use crate::domain::security::{SessionFileLock, enforce_private_file};
use crate::error::{AppError, AppResult};

impl NativeWhatsAppAdapter {
    /// Runs the native `whatsapp-rust` bot in a supervised loop until shutdown or terminal state.
    pub async fn run_supervisor(&self, mut shutdown_rx: watch::Receiver<bool>) -> AppResult<()> {
        let _session_lock = SessionFileLock::acquire(&self.config.store_dir)?;
        let mut relink_rx = self.relink_tx.subscribe();
        let mut seen_relink = *relink_rx.borrow();
        let backoff = BackoffPolicy::default();
        let mut attempt: u32 = 0;

        loop {
            if *shutdown_rx.borrow() {
                break;
            }

            let session_outcome = self
                .run_single_session(&mut shutdown_rx, &mut relink_rx)
                .await;
            let relink_now = *relink_rx.borrow();
            if relink_now != seen_relink {
                seen_relink = relink_now;
                info!("in-process relink requested; clearing session.db* and restarting pairing");
                remove_session_db_files(&self.config.session_db_path());
                self.pairing.reset_for_relink();
                self.health.mark_awaiting_qr();
                attempt = 0;
                continue;
            }

            match session_outcome {
                Ok(true) => break,
                Ok(false) => {
                    attempt = 0;
                }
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
                if status == crate::domain::protocol::ConnectionStatus::LoggedOut {
                    notify_desktop_logged_out();
                    info!(
                        "waiting for in-process relink (POST /api/auth/relink or relink_session) or shutdown"
                    );
                    tokio::select! {
                        _ = relink_rx.changed() => {
                            let latest = *relink_rx.borrow();
                            if latest != seen_relink {
                                seen_relink = latest;
                                remove_session_db_files(&self.config.session_db_path());
                                self.pairing.reset_for_relink();
                                self.health.mark_awaiting_qr();
                                attempt = 0;
                                continue;
                            }
                        }
                        _ = shutdown_rx.changed() => {
                            if *shutdown_rx.borrow() {
                                break;
                            }
                        }
                    }
                }
                break;
            }

            let delay = backoff.delay_for(attempt);
            attempt = attempt.saturating_add(1);
            info!(
                attempt,
                delay_secs = delay.as_secs(),
                "scheduling whatsapp reconnect"
            );

            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = relink_rx.changed() => {
                    let latest = *relink_rx.borrow();
                    if latest != seen_relink {
                        seen_relink = latest;
                        remove_session_db_files(&self.config.session_db_path());
                        self.pairing.reset_for_relink();
                        self.health.mark_awaiting_qr();
                        attempt = 0;
                    }
                }
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
            }
        }

        if let Some(client) = self.take_client() {
            let _ = client.shutdown().await;
        }
        Ok(())
    }

    async fn run_single_session(
        &self,
        shutdown_rx: &mut watch::Receiver<bool>,
        relink_rx: &mut watch::Receiver<u64>,
    ) -> AppResult<bool> {
        crate::domain::security::enforce_private_dir(&self.config.store_dir)?;
        if self.config.media_retention_days > 0 {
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
        let session_path = self.config.session_db_path();
        let session_path_str = session_path
            .to_str()
            .ok_or_else(|| AppError::Validation("invalid UTF-8 session db path".to_string()))?;

        let raw_backend = SqliteStore::open(session_path_str)
            .await
            .map_err(|e| AppError::Storage(format!("failed opening session store: {e}")))?;
        let _ = enforce_private_file(&session_path);
        let backend = SelfChatRetryBackend::new(raw_backend).await;
        match self.store.sync_lid_mappings_from_session_db(&session_path) {
            Ok(n) if n > 0 => info!(count = n, "synchronized LID mappings from session.db"),
            Err(err) => warn!("failed initial LID sync from session.db: {err}"),
            _ => {}
        }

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
            let opts = PairCodeOptions {
                phone_number: digits,
                ..Default::default()
            };
            builder = builder.with_pair_code(opts);
        }

        let webhooks = match self.webhooks.read() {
            Ok(g) => g.clone(),
            Err(p) => p.into_inner().clone(),
        };
        let event_ctx = Arc::new(ProtocolEventContext {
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
            active_calls: self.active_calls.clone(),
            qr_visible: AtomicBool::new(false),
            webhooks,
        });
        let watched_kinds = &[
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

        builder = builder.on_event_for(watched_kinds, move |event, client| {
            let ctx = event_ctx.clone();
            async move {
                handle_protocol_event(&event, &client, &ctx).await;
            }
        });

        let bot = builder
            .build()
            .await
            .map_err(|e| AppError::Protocol(format!("failed building whatsapp bot: {e}")))?;

        let client = bot.client();
        client.set_pq_signal_policy(PqSignalPolicy::FollowServer);
        self.set_client(Some(client.clone()));
        let mut handle = bot.spawn();

        let should_stop = tokio::select! {
            outcome = &mut handle => {
                match outcome {
                    BotRunOutcome::Completed(RunCompletionReason::ShutdownRequested) => true,
                    BotRunOutcome::Completed(RunCompletionReason::AutoReconnectDisabled { protocol_error, .. }) => {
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
            _ = relink_rx.changed() => {
                let _ = client.shutdown().await;
                let _ = handle.shutdown().await;
                false
            }
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    let _ = client.shutdown().await;
                    let _ = handle.shutdown().await;
                    true
                } else {
                    false
                }
            }
        };

        self.set_client(None);
        Ok(should_stop)
    }
}

pub(super) fn remove_session_db_files(session_db_path: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let mut os = session_db_path.as_os_str().to_os_string();
        os.push(suffix);
        let target = PathBuf::from(os);
        if target.exists() {
            let _ = std::fs::remove_file(&target);
        }
    }
}

pub(super) fn notify_desktop_logged_out() {
    tokio::spawn(async {
        let _ = Command::new("notify-send")
            .args([
                "-u",
                "critical",
                "whatsapp-mcp-rs",
                "WhatsApp session logged out (DeviceRemoved). Trigger relink_session or POST /api/auth/relink to scan a fresh QR.",
            ])
            .status()
            .await;
    });
}

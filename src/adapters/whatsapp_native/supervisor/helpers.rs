//! Pure helpers, event classification, and shared state tracking for the session supervisor.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, PoisonError, RwLock};

#[cfg(target_os = "linux")]
use tokio::process::Command;
use tokio::sync::watch;
use tracing::{info, warn};
use whatsapp_rust::bot::{Bot, BotRunOutcome};
use whatsapp_rust::http::UreqHttpClient;
use whatsapp_rust::prelude::{Event, EventKind, RunCompletionReason, SqliteStore, TokioRuntime};
use whatsapp_rust::transport::TokioWebSocketTransportFactory;
use whatsapp_rust::wacore::pair_code::PairCodeOptions;
use whatsapp_rust::wacore::store::DevicePropsOverride;
use whatsapp_rust::wacore::types::events::ConnectFailureReason;

use crate::adapters::whatsapp_native::NativeWhatsAppAdapter;
use crate::adapters::whatsapp_native::events::{ProtocolEventContext, handle_protocol_event};
use crate::adapters::whatsapp_native::retry_backend::SelfChatRetryBackend;
use crate::domain::auto_relink::{AutoRelinkState, SessionTermination};
use crate::domain::presence::PresenceHub;
use crate::domain::protocol::{DevicePlatform, ProtocolHealth, WaVersion};
use crate::domain::security::{SecurityPolicy, enforce_private_file};
use crate::error::{AppError, AppResult};

pub(in crate::adapters::whatsapp_native) const WATCHED_EVENT_KINDS: &[EventKind] = &[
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
    EventKind::Presence,
];

/// Synchronized tracker pairing the one-shot auto-relink state machine with the latest termination cause.
#[derive(Debug, Default)]
pub(in crate::adapters::whatsapp_native) struct AutoRelinkTracker {
    pub(super) state: AutoRelinkState,
    pub(super) pending_termination: Option<SessionTermination>,
}

/// Lightweight event observer handed to `whatsapp-rust`'s event loop without retaining guards across `.await`.
#[derive(Clone)]
pub(super) struct SupervisorRelinkHook {
    pub(super) auto_relink: Arc<RwLock<AutoRelinkTracker>>,
    pub(super) presence: Arc<PresenceHub>,
    pub(super) health: ProtocolHealth,
    pub(super) park_tx: watch::Sender<bool>,
}

impl SupervisorRelinkHook {
    pub(super) fn observe_event(&self, event: &Event) {
        match event {
            Event::Connected(_) | Event::PairSuccess(_) => {
                let mut guard = write_tracker(&self.auto_relink);
                guard.state.on_connected();
                guard.pending_termination = None;
            }
            Event::PairingQrCodesExhausted(_) => {
                let should_park = {
                    let mut guard = write_tracker(&self.auto_relink);
                    if guard.state == AutoRelinkState::InProgress {
                        let _ = guard.state.on_qr_exhausted();
                        true
                    } else {
                        false
                    }
                };
                if should_park {
                    self.health.mark_awaiting_relink(
                        "One-shot auto-relink QR expired; call relink_session or POST /api/auth/relink to scan a fresh QR.",
                    );
                    self.park_tx.send_replace(true);
                }
            }
            _ => {
                if let Some(term) = classify_event_termination(event) {
                    {
                        let mut guard = write_tracker(&self.auto_relink);
                        record_termination(&mut guard.pending_termination, term);
                    }
                    if term == SessionTermination::LoggedOutRevoked {
                        self.presence.clear();
                    }
                }
            }
        }
    }
}

pub(super) fn write_tracker(
    lock: &RwLock<AutoRelinkTracker>,
) -> std::sync::RwLockWriteGuard<'_, AutoRelinkTracker> {
    lock.write().unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn classify_event_termination(event: &Event) -> Option<SessionTermination> {
    match event {
        Event::LoggedOut(lo) => match lo.reason {
            ConnectFailureReason::AccountLocked => Some(SessionTermination::AccountLocked),
            ConnectFailureReason::TempBanned => Some(SessionTermination::TemporaryBan),
            ConnectFailureReason::ClientOutdated => Some(SessionTermination::ClientOutdated),
            _ => Some(SessionTermination::LoggedOutRevoked),
        },
        Event::ConnectFailure(cf) => match cf.reason {
            ConnectFailureReason::LoggedOut | ConnectFailureReason::UnknownLogout => {
                Some(SessionTermination::LoggedOutRevoked)
            }
            ConnectFailureReason::AccountLocked => Some(SessionTermination::AccountLocked),
            ConnectFailureReason::TempBanned => Some(SessionTermination::TemporaryBan),
            ConnectFailureReason::ClientOutdated => Some(SessionTermination::ClientOutdated),
            _ => None,
        },
        Event::TemporaryBan(_) => Some(SessionTermination::TemporaryBan),
        Event::ClientOutdated(_) => Some(SessionTermination::ClientOutdated),
        Event::StreamReplaced(_) => Some(SessionTermination::StreamReplaced),
        _ => None,
    }
}

fn record_termination(slot: &mut Option<SessionTermination>, next: SessionTermination) {
    if slot.is_some_and(SessionTermination::preserves_session) && !next.preserves_session() {
        return;
    }
    *slot = Some(next);
}

pub(super) fn fallback_logged_out_termination(last_error: Option<&str>) -> SessionTermination {
    if last_error.is_some_and(|msg| msg.contains("AccountLocked")) {
        SessionTermination::AccountLocked
    } else {
        SessionTermination::LoggedOutRevoked
    }
}

pub(super) fn log_shutdown_report(report: whatsapp_rust::ShutdownReport) {
    if !report.is_clean() {
        warn!(
            ?report,
            "whatsapp client shutdown completed with pending drains or errors"
        );
    }
}

pub(super) fn log_bot_shutdown_report(report: whatsapp_rust::bot::BotShutdownReport) {
    if !report.is_clean() {
        warn!(
            ?report,
            "whatsapp bot shutdown completed with pending drains or errors"
        );
    }
}

pub(super) fn map_bot_outcome(outcome: BotRunOutcome) -> bool {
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

pub(in crate::adapters::whatsapp_native) fn remove_session_db_files(session_db_path: &Path) {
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

#[cfg(target_os = "linux")]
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

#[cfg(not(target_os = "linux"))]
pub(super) fn notify_desktop_logged_out() {}

pub(super) async fn wait_for_park_signal(park_rx: &mut watch::Receiver<bool>) {
    if park_rx.wait_for(|&parked| parked).await.is_err() {
        std::future::pending::<()>().await;
    }
}

pub(super) async fn prune_media_if_enabled(adapter: &NativeWhatsAppAdapter) {
    if adapter.config.media_retention_days == 0 {
        return;
    }
    let media_dir = adapter.config.media_dir();
    let retention_days = adapter.config.media_retention_days;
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

pub(super) async fn prepare_session_backend(
    adapter: &NativeWhatsAppAdapter,
) -> AppResult<SelfChatRetryBackend> {
    let session_path = adapter.config.session_db_path();
    let session_path_str = session_path
        .to_str()
        .ok_or_else(|| AppError::Validation("invalid UTF-8 session db path".to_string()))?;

    let raw_backend = SqliteStore::open(session_path_str)
        .await
        .map_err(|e| AppError::Storage(format!("failed opening session store: {e}")))?;
    enforce_private_file(&session_path)?;
    let backend = SelfChatRetryBackend::new(raw_backend).await;
    match adapter
        .store
        .sync_lid_mappings_from_session_db(&session_path)
    {
        Ok(n) if n > 0 => info!(count = n, "synchronized LID mappings from session.db"),
        Err(err) => warn!("failed initial LID sync from session.db: {err}"),
        _ => {}
    }
    Ok(backend)
}

pub(super) fn build_event_context(adapter: &NativeWhatsAppAdapter) -> Arc<ProtocolEventContext> {
    let raw_webhooks = match adapter.webhooks.read() {
        Ok(g) => g.clone(),
        Err(p) => p.into_inner().clone(),
    };
    let (webhooks, webhook_policy) = match SecurityPolicy::new(
        false,
        adapter.config.allow_recipients.as_deref(),
    )
    .and_then(|p| p.with_allowed_chats(adapter.config.allow_chats.as_deref()))
    {
        Ok(policy) => (raw_webhooks, Some(policy)),
        Err(err) => {
            warn!(%err, "failed building webhook security policy; disabling webhooks (fail-closed)");
            (None, None)
        }
    };
    let attached_policy = match adapter.security_policy.read() {
        Ok(g) => g.clone(),
        Err(p) => p.into_inner().clone(),
    };
    let security_policy = attached_policy.or_else(|| webhook_policy.clone());
    Arc::new(ProtocolEventContext {
        health: adapter.health.clone(),
        store: adapter.store.clone(),
        pairing: adapter.pairing.clone(),
        presence: adapter.presence.clone(),
        qr_mode: adapter.config.qr_mode,
        browser: adapter.config.browser,
        browser_bin: adapter.config.browser_bin.clone(),
        browser_base_url: adapter.config.local_browser_base_url(),
        session_db_path: adapter.config.session_db_path(),
        stealth_presence: adapter.config.stealth_presence,
        auto_reject_calls: adapter.config.auto_reject_calls,
        chat_lock: adapter.chat_lock.clone(),
        security_policy,
        active_calls: adapter.active_calls.clone(),
        qr_visible: AtomicBool::new(false),
        relink_pending: adapter.relink_pending.clone(),
        next_qr_open_browser: adapter.next_qr_open_browser.clone(),
        webhooks,
        webhook_policy,
    })
}

pub(super) async fn build_bot(
    adapter: &NativeWhatsAppAdapter,
    backend: SelfChatRetryBackend,
    event_ctx: Arc<ProtocolEventContext>,
    relink_hook: SupervisorRelinkHook,
) -> AppResult<Bot> {
    let platform = DevicePlatform::parse(&adapter.config.device_platform)?;
    let device_props = DevicePropsOverride::new()
        .with_os(adapter.config.device_name.clone())
        .with_platform_type(platform.to_wa_platform_type());

    let mut builder = Bot::builder()
        .with_backend(backend)
        .with_transport_factory(TokioWebSocketTransportFactory::new())
        .with_http_client(UreqHttpClient::new())
        .with_runtime(TokioRuntime)
        .with_device_props(device_props);

    if let Some(raw_version) = adapter.config.wa_version.as_deref() {
        let parsed = WaVersion::parse(raw_version)?;
        builder = builder.with_version(parsed.as_tuple());
        info!(version = %raw_version, "using pinned WA_VERSION override");
    }
    if let Some(ref phone) = adapter.config.pair_phone {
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
        let hook = relink_hook.clone();
        async move {
            handle_protocol_event(&event, &client, &ctx).await;
            hook.observe_event(&event);
        }
    });
    builder
        .build()
        .await
        .map_err(|e| AppError::Protocol(format!("failed building whatsapp bot: {e}")))
}

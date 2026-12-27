//! Modular native `whatsapp-rust 0.9` adapter organized by protocol domain
//! (supervisor, event dispatcher, protobuf extractor, media ops, and thin gateway delegation).

mod events;
mod extractor;
mod gateway;
mod media_ops;
mod ops_chats_social;
mod ops_contacts_business;
mod ops_groups;
mod ops_messaging;
mod ops_session_presence;
mod ops_v5;
mod retry_backend;
mod supervisor;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, VecDeque};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicU8};
use std::sync::{Arc, RwLock};

use tokio::sync::watch;
use whatsapp_rust::download::DownloadLimits;
use whatsapp_rust::prelude::{Client, Jid};

use crate::config::AppConfig;
use crate::domain::chat_lock::ChatLockHub;
use crate::domain::jid::normalize_recipient;
use crate::domain::pairing::PairingHub;
use crate::domain::presence::PresenceHub;
use crate::domain::protocol::{ConnectionStatus, ProtocolHealth, VersionSource, WaVersion};
use crate::domain::updater::StagedUpdater;
use crate::domain::webhooks::WebhookDispatcher;
use crate::error::{AppError, AppResult};
use crate::storage::sqlite::SqliteMessageStore;

pub use extractor::{ExtractedEvent, ExtractedMessageFields, extract_message_payload};

pub(super) const MAX_ACTIVE_CALLS: usize = 128;
pub(super) const NEXT_QR_OPEN_DEFAULT: u8 = 0;
pub(super) const NEXT_QR_OPEN_FORCE: u8 = 1;
pub(super) const NEXT_QR_OPEN_SUPPRESS: u8 = 2;

/// Bounded FIFO registry mapping active call IDs to `(peer, creator)` JIDs.
#[derive(Debug, Default)]
pub(super) struct ActiveCallRegistry {
    order: VecDeque<String>,
    entries: HashMap<String, (Jid, Jid)>,
    capacity: usize,
}

impl ActiveCallRegistry {
    pub(super) fn new() -> Self {
        Self::with_capacity(MAX_ACTIVE_CALLS)
    }

    pub(super) fn with_capacity(capacity: usize) -> Self {
        Self {
            order: VecDeque::with_capacity(capacity),
            entries: HashMap::with_capacity(capacity),
            capacity: capacity.max(1),
        }
    }

    pub(super) fn insert(&mut self, call_id: &str, peer: Jid, creator: Jid) {
        if self.entries.contains_key(call_id) {
            self.order.retain(|id| id != call_id);
        } else {
            while self.entries.len() >= self.capacity {
                let Some(oldest) = self.order.pop_front() else {
                    break;
                };
                self.entries.remove(&oldest);
            }
        }
        self.order.push_back(call_id.to_string());
        self.entries.insert(call_id.to_string(), (peer, creator));
    }

    pub(super) fn get(&self, call_id: &str) -> Option<(Jid, Jid)> {
        self.entries.get(call_id).cloned()
    }

    pub(super) fn remove(&mut self, call_id: &str) -> Option<(Jid, Jid)> {
        let removed = self.entries.remove(call_id);
        if removed.is_some() {
            self.order.retain(|id| id != call_id);
        }
        removed
    }

    pub(super) fn clear(&mut self) {
        self.order.clear();
        self.entries.clear();
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Native `whatsapp-rust 0.9` adapter implementing `WhatsAppGateway` plus resilient background supervision.
pub struct NativeWhatsAppAdapter {
    pub(super) config: AppConfig,
    pub(super) store: SqliteMessageStore,
    pub(super) health: ProtocolHealth,
    pub(super) pairing: Arc<PairingHub>,
    pub(super) presence: Arc<PresenceHub>,
    auto_relink: Arc<RwLock<supervisor::AutoRelinkTracker>>,
    pub(super) chat_lock: Arc<ChatLockHub>,
    pub(super) client_slot: Arc<RwLock<Option<Arc<Client>>>>,
    pub(super) relink_tx: watch::Sender<u64>,
    pub(super) relink_pending: Arc<AtomicBool>,
    pub(super) next_qr_open_browser: Arc<AtomicU8>,
    pub(super) updater: StagedUpdater,
    pub(super) shutdown_tx: Arc<RwLock<Option<watch::Sender<bool>>>>,
    pub(super) webhooks: Arc<RwLock<Option<WebhookDispatcher>>>,
    pub(super) security_policy: Arc<RwLock<Option<crate::domain::security::SecurityPolicy>>>,
    pub(super) active_calls: Arc<RwLock<ActiveCallRegistry>>,
}

impl NativeWhatsAppAdapter {
    pub fn new(
        config: AppConfig,
        store: SqliteMessageStore,
        pairing: Arc<PairingHub>,
    ) -> AppResult<Self> {
        let version_source = match config.wa_version.as_deref() {
            Some(raw) => {
                WaVersion::parse(raw)?;
                VersionSource::EnvOverride(raw.trim().to_string())
            }
            None => VersionSource::AutoSwJs,
        };
        let (relink_tx, _) = watch::channel(0u64);
        let updater = StagedUpdater::new(config.store_dir.clone());
        let health = ProtocolHealth::new(version_source);
        health.set_stealth_presence(config.stealth_presence);

        Ok(Self {
            config,
            store,
            health,
            pairing,
            presence: Arc::new(PresenceHub::new()),
            auto_relink: Arc::new(RwLock::new(supervisor::AutoRelinkTracker::default())),
            chat_lock: Arc::new(ChatLockHub::new()),
            client_slot: Arc::new(RwLock::new(None)),
            relink_tx,
            relink_pending: Arc::new(AtomicBool::new(false)),
            next_qr_open_browser: Arc::new(AtomicU8::new(NEXT_QR_OPEN_DEFAULT)),
            updater,
            shutdown_tx: Arc::new(RwLock::new(None)),
            webhooks: Arc::new(RwLock::new(None)),
            security_policy: Arc::new(RwLock::new(None)),
            active_calls: Arc::new(RwLock::new(ActiveCallRegistry::new())),
        })
    }

    pub(super) fn download_limits(&self) -> DownloadLimits {
        match self.config.max_media_mb.filter(|&mb| mb > 0) {
            Some(mb) => {
                let plain = mb.saturating_mul(1024 * 1024);
                let wire = plain.saturating_add(1024 * 1024);
                DownloadLimits::new(wire, plain)
            }
            None => DownloadLimits::default(),
        }
    }

    pub fn attach_webhook_dispatcher(&self, dispatcher: WebhookDispatcher) {
        match self.webhooks.write() {
            Ok(mut guard) => *guard = Some(dispatcher),
            Err(poisoned) => *poisoned.into_inner() = Some(dispatcher),
        }
    }

    /// Attaches the shared daemon [`crate::domain::security::SecurityPolicy`] so inbound
    /// automations such as `--auto-reject-calls` honor `--read-only`, kill-switch, and allowlists.
    pub fn attach_security_policy(&self, policy: crate::domain::security::SecurityPolicy) {
        match self.security_policy.write() {
            Ok(mut guard) => *guard = Some(policy),
            Err(poisoned) => *poisoned.into_inner() = Some(policy),
        }
    }

    pub fn updater(&self) -> &StagedUpdater {
        &self.updater
    }

    pub fn attach_shutdown_tx(&self, tx: watch::Sender<bool>) {
        match self.shutdown_tx.write() {
            Ok(mut guard) => *guard = Some(tx),
            Err(poisoned) => *poisoned.into_inner() = Some(tx),
        }
    }

    pub fn chat_lock(&self) -> Arc<ChatLockHub> {
        self.chat_lock.clone()
    }

    pub fn presence(&self) -> Arc<PresenceHub> {
        self.presence.clone()
    }

    pub fn health_tracker(&self) -> &ProtocolHealth {
        &self.health
    }

    pub(super) fn clear_active_calls(&self) {
        match self.active_calls.write() {
            Ok(mut guard) => guard.clear(),
            Err(poisoned) => poisoned.into_inner().clear(),
        }
    }

    pub(super) fn set_client(&self, client: Option<Arc<Client>>) {
        match self.client_slot.write() {
            Ok(mut guard) => *guard = client,
            Err(poisoned) => *poisoned.into_inner() = client,
        }
    }

    pub(super) fn take_client(&self) -> Option<Arc<Client>> {
        match self.client_slot.write() {
            Ok(mut guard) => guard.take(),
            Err(poisoned) => poisoned.into_inner().take(),
        }
    }

    pub(super) fn active_client(&self) -> AppResult<Arc<Client>> {
        let snap = self.health.snapshot();
        if snap.last_event.as_deref() == Some("account_locked") {
            return Err(AppError::Gateway(
                "account_locked: WhatsApp account is locked (403). Session files were preserved; resolve the lock in the WhatsApp app before reconnecting.".to_string(),
            ));
        }
        if matches!(
            snap.status,
            ConnectionStatus::LoggedOut | ConnectionStatus::AwaitingRelink
        ) {
            return Err(AppError::Gateway(
                "session_logged_out: WhatsApp session is logged out and awaiting relink. Call `relink_session` (MCP), click Relink Session in /qr, or POST /api/auth/relink to scan a fresh QR (messages.db is preserved).".to_string(),
            ));
        }
        self.client_slot
            .read()
            .map_err(|_| AppError::Protocol("client slot lock poisoned".to_string()))?
            .clone()
            .ok_or_else(|| {
                AppError::Gateway("WhatsApp client is not connected right now".to_string())
            })
    }

    pub(super) fn parse_jid(&self, recipient: &str) -> AppResult<(String, Jid)> {
        let normalized = normalize_recipient(recipient)?;
        let jid = Jid::from_str(&normalized).map_err(|e| {
            AppError::Validation(format!("invalid WhatsApp JID '{normalized}': {e}"))
        })?;
        Ok((normalized, jid))
    }

    /// Resolves a send target to its canonical chat JID (`@lid` when known/existing for 1:1 chats)
    /// so outbound messages route through the active LID namespace and never fork duplicate PN/LID
    /// chat rows in `messages.db`.
    pub(super) fn parse_send_jid(&self, recipient: &str) -> AppResult<(String, Jid)> {
        let canonical = self.store.resolve_canonical_chat_jid(recipient)?;
        let jid = Jid::from_str(&canonical).map_err(|e| {
            AppError::Validation(format!("invalid WhatsApp JID '{canonical}': {e}"))
        })?;
        Ok((canonical, jid))
    }

    pub(super) fn resolve_status_recipients(&self, recipients: &[String]) -> AppResult<Vec<Jid>> {
        if !recipients.is_empty() {
            let mut out = Vec::with_capacity(recipients.len());
            for raw in recipients {
                out.push(self.parse_jid(raw)?.1);
            }
            return Ok(out);
        }
        let chats = self.store.list_chats(
            None,
            200,
            0,
            false,
            crate::domain::models::ChatSortBy::LastActive,
            false,
        )?;
        let mut out = Vec::new();
        for c in chats {
            if !c.is_group
                && c.jid.ends_with("@s.whatsapp.net")
                && let Ok(j) = Jid::from_str(&c.jid)
            {
                out.push(j);
            }
        }
        if out.is_empty() {
            return Err(AppError::Validation(
                "no status recipients found; pass explicit `recipients` phone numbers or JIDs"
                    .to_string(),
            ));
        }
        Ok(out)
    }

    pub(super) fn own_sender_label(&self) -> String {
        self.health
            .snapshot()
            .connected_jid
            .unwrap_or_else(|| "me".to_string())
    }
}

//! Protocol event dispatcher delegating `whatsapp-rust` events to focused domain handlers.

mod calls;
mod history;
mod messages;
mod session;
mod state;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8};
use std::sync::{Arc, RwLock};

use chrono::{DateTime, TimeZone, Utc};
use tracing::warn;
use whatsapp_rust::prelude::{Client, Event, Jid};

use super::ActiveCallRegistry;
use crate::config::QrMode;
use crate::domain::browser::BrowserChoice;
use crate::domain::chat_lock::ChatLockHub;
use crate::domain::pairing::PairingHub;
use crate::domain::presence::PresenceHub;
use crate::domain::protocol::ProtocolHealth;
use crate::domain::security::SecurityPolicy;
use crate::domain::webhooks::WebhookDispatcher;
use crate::storage::sqlite::SqliteMessageStore;

#[cfg(test)]
pub(super) use session::handle_pairing_qr_code;
#[cfg(test)]
pub(super) use state::handle_state_event;

pub(super) struct ProtocolEventContext {
    pub(super) health: ProtocolHealth,
    pub(super) store: SqliteMessageStore,
    pub(super) pairing: Arc<PairingHub>,
    pub(super) presence: Arc<PresenceHub>,
    pub(super) qr_mode: QrMode,
    pub(super) browser: BrowserChoice,
    pub(super) browser_bin: Option<PathBuf>,
    pub(super) browser_base_url: String,
    pub(super) session_db_path: PathBuf,
    pub(super) stealth_presence: bool,
    pub(super) auto_reject_calls: bool,
    pub(super) chat_lock: Arc<ChatLockHub>,
    pub(super) security_policy: Option<SecurityPolicy>,
    pub(super) active_calls: Arc<RwLock<ActiveCallRegistry>>,
    pub(super) qr_visible: AtomicBool,
    pub(super) relink_pending: Arc<AtomicBool>,
    pub(super) next_qr_open_browser: Arc<AtomicU8>,
    pub(super) webhooks: Option<WebhookDispatcher>,
    pub(super) webhook_policy: Option<SecurityPolicy>,
}

/// Dispatches an inbound `whatsapp-rust` protocol event to its domain handler.
pub(super) async fn handle_protocol_event(
    event: &Event,
    client: &Arc<Client>,
    ctx: &ProtocolEventContext,
) {
    match event {
        Event::Connected(conn) => session::handle_connected(conn, client, ctx).await,
        Event::PairSuccess(pair) => session::handle_pair_success(pair, ctx),
        Event::PairingQrCode(qr) => session::handle_pairing_qr_code(qr, ctx),
        Event::PairingQrCodesExhausted(_) => session::handle_pairing_qr_exhausted(ctx),
        Event::PairingCode(code) => session::handle_pairing_code(code, ctx),
        Event::Disconnected(disc) => session::handle_disconnected(disc, ctx),
        Event::ClientOutdated(_) => session::handle_client_outdated(ctx),
        Event::LoggedOut(lo) => session::handle_logged_out(lo, ctx),
        Event::TemporaryBan(ban) => session::handle_temporary_ban(ban, ctx),
        Event::StreamReplaced(_) => session::handle_stream_replaced(ctx),
        Event::ConnectFailure(cf) => session::handle_connect_failure(cf, ctx),
        Event::Messages(batch) => messages::handle_messages_batch(batch, ctx),
        Event::HistorySync(lazy) => history::handle_history_sync(lazy, ctx),
        Event::IncomingCall(call) => calls::handle_incoming_call(call, client, ctx).await,
        Event::MissedCall(missed) => calls::handle_missed_call(missed, ctx),
        Event::CallEndedElsewhere(ended) => calls::handle_call_ended_elsewhere(ended, ctx),
        Event::Presence(_) => state::handle_state_event(event, ctx),
        _ => state::handle_state_event(event, ctx),
    }
}

/// Fails closed when any involved chat or peer JID is locked or violates scoped allowlists.
pub(super) fn is_webhook_allowed(
    ctx: &ProtocolEventContext,
    primary_jid: &str,
    extra_lock_jids: &[&str],
    allowlist_extra_jids: &[&str],
) -> bool {
    let mut lock_candidates = BTreeSet::new();
    for raw in std::iter::once(primary_jid).chain(extra_lock_jids.iter().copied()) {
        if raw.trim().is_empty() {
            continue;
        }
        let expanded = ctx.store.resolve_jid_equivalents(raw);
        if expanded.is_empty() {
            return false;
        }
        for jid in expanded {
            lock_candidates.insert(jid);
        }
    }
    if lock_candidates.is_empty() {
        return false;
    }
    for cand in &lock_candidates {
        match ctx.store.is_chat_locked(cand) {
            Ok(true) => return false,
            Ok(false) => {}
            Err(err) => {
                warn!(jid = %cand, %err, "failing closed on webhook lock check");
                return false;
            }
        }
    }

    let Some(ref policy) = ctx.webhook_policy else {
        return true;
    };
    if policy.allowed_recipients.is_none() && policy.allowed_chats.is_none() {
        return true;
    }

    let mut allow_candidates = BTreeSet::new();
    for raw in std::iter::once(primary_jid).chain(allowlist_extra_jids.iter().copied()) {
        if raw.trim().is_empty() {
            continue;
        }
        for jid in ctx.store.resolve_jid_equivalents(raw) {
            allow_candidates.insert(jid);
        }
    }
    let list: Vec<String> = allow_candidates.into_iter().collect();
    policy
        .check_write_candidates(Some(primary_jid), &list)
        .is_ok()
}

pub(super) fn collect_lid_pair(
    primary: &str,
    alt: Option<&Jid>,
    pairs: &mut Vec<(String, String)>,
) {
    let Some(alt_jid) = alt else {
        return;
    };
    let clean_primary = match primary.split_once('@') {
        Some((user, server)) => format!("{}@{server}", user.split(':').next().unwrap_or(user)),
        None => primary.to_string(),
    };
    let alt_str = alt_jid.to_non_ad().to_string();
    if clean_primary.ends_with("@lid") && alt_str.ends_with("@s.whatsapp.net") {
        pairs.push((clean_primary, alt_str));
    } else if alt_str.ends_with("@lid") && clean_primary.ends_with("@s.whatsapp.net") {
        pairs.push((alt_str, clean_primary));
    }
}

pub(super) fn ts_to_datetime(secs: i64) -> DateTime<Utc> {
    ts_to_opt(secs).unwrap_or_else(Utc::now)
}

pub(super) fn ts_to_opt(secs: i64) -> Option<DateTime<Utc>> {
    Utc.timestamp_opt(secs, 0).single()
}

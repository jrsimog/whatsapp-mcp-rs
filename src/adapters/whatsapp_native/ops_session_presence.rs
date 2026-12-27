//! Session relink, self-update, and zero-oracle presence probe operations for [`NativeWhatsAppAdapter`].

use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use tokio::sync::broadcast;
use tracing::warn;
use whatsapp_rust::prelude::{Client, Jid};

use super::{NEXT_QR_OPEN_FORCE, NEXT_QR_OPEN_SUPPRESS, NativeWhatsAppAdapter};
use crate::domain::models::{PresenceInfo, RelinkStatus};
use crate::domain::pairing::PairingUpdate;
use crate::domain::presence::{
    PresenceHub, PresenceWaitSecs, STEALTH_PRESENCE_NOTE, normalize_presence_jid,
    pace_locked_presence_response, validate_presence_jid,
};
use crate::domain::protocol::ConnectionStatus;
use crate::domain::updater::{UpdateApplyResult, UpdateStatus};
use crate::error::{AppError, AppResult};

struct PresenceUnsubscribeGuard {
    client: Arc<Client>,
    jid: Jid,
    active: bool,
}

impl PresenceUnsubscribeGuard {
    fn new(client: Arc<Client>, jid: Jid) -> Self {
        Self {
            client,
            jid,
            active: true,
        }
    }

    async fn finish(mut self) {
        if let Err(err) = self.client.presence().unsubscribe(&self.jid).await {
            warn!(jid = %self.jid, %err, "failed unsubscribing from presence probe");
        }
        self.active = false;
    }
}

impl Drop for PresenceUnsubscribeGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let client = self.client.clone();
        let jid = self.jid.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                if let Err(err) = client.presence().unsubscribe(&jid).await {
                    warn!(jid = %jid, %err, "failed unsubscribing from cancelled presence probe");
                }
            });
        }
    }
}

impl NativeWhatsAppAdapter {
    pub(super) async fn impl_trigger_relink(
        &self,
        wait_seconds: u64,
        open_browser: bool,
    ) -> AppResult<RelinkStatus> {
        self.next_qr_open_browser.store(
            if open_browser {
                NEXT_QR_OPEN_FORCE
            } else {
                NEXT_QR_OPEN_SUPPRESS
            },
            Ordering::Release,
        );
        self.relink_pending.store(true, Ordering::Release);
        self.pairing.reset_for_relink();
        self.presence.clear();
        let mut rx = self.pairing.subscribe();
        let next = self.relink_tx.borrow().saturating_add(1);
        self.relink_tx.send_replace(next);

        let wait_cap = wait_seconds.clamp(1, 180);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(wait_cap);
        loop {
            if let Some(status) = self.evaluate_relink_update(&rx.borrow()) {
                return Ok(status);
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            tokio::select! {
                changed = rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                }
                _ = tokio::time::sleep(remaining) => break,
            }
        }

        let snap = self.health.snapshot();
        let qr_url = self
            .pairing
            .current_token()
            .map(|tok| self.qr_url_for(&tok));
        Ok(RelinkStatus {
            status: if snap.status == ConnectionStatus::Connected {
                "connected".to_string()
            } else {
                "awaiting_qr".to_string()
            },
            qr_url,
            connected_jid: snap.connected_jid,
            message: "In-process relink triggered (session.db* cleared; messages.db preserved). Scan the QR code to finish pairing.".to_string(),
        })
    }

    fn evaluate_relink_update(&self, update: &PairingUpdate) -> Option<RelinkStatus> {
        match update {
            PairingUpdate::Qr { .. } => {
                let token = self.pairing.current_token()?;
                let url = self.qr_url_for(&token);
                Some(RelinkStatus {
                    status: "awaiting_qr".to_string(),
                    qr_url: Some(url),
                    connected_jid: None,
                    message: "In-process relink triggered (session.db* cleared; messages.db preserved). Scan the QR code to finish pairing.".to_string(),
                })
            }
            PairingUpdate::Connected { jid } => Some(RelinkStatus {
                status: "connected".to_string(),
                qr_url: None,
                connected_jid: jid.clone().or_else(|| self.health.snapshot().connected_jid),
                message: "WhatsApp session re-linked and connected.".to_string(),
            }),
            PairingUpdate::Waiting | PairingUpdate::Expired => None,
        }
    }

    fn qr_url_for(&self, token: &str) -> String {
        format!(
            "{}/qr?token={token}",
            self.config.local_browser_base_url().trim_end_matches('/')
        )
    }

    pub(super) async fn impl_check_update(&self, background: bool) -> AppResult<UpdateStatus> {
        if background {
            Ok(self.updater.trigger_background_check())
        } else {
            self.updater.check_and_stage_now().await
        }
    }

    pub(super) async fn impl_apply_update(
        &self,
        confirm_restart: bool,
    ) -> AppResult<UpdateApplyResult> {
        let tx = match self.shutdown_tx.read() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        self.updater
            .apply_staged(confirm_restart, None, tx.as_ref())
    }

    pub(super) async fn impl_check_presence(
        &self,
        jid: &str,
        wait_secs: PresenceWaitSecs,
    ) -> AppResult<PresenceInfo> {
        let normalized = validate_presence_jid(jid)?;
        let snap = self.health.snapshot();
        let stealth_note = if snap.stealth_presence == Some(true) {
            STEALTH_PRESENCE_NOTE
        } else {
            ""
        };
        let candidates = self.resolve_presence_candidates(&normalized);
        if self.is_presence_target_locked(&candidates) {
            pace_locked_presence_response(
                &self.presence,
                &candidates,
                &normalized,
                snap.status,
                wait_secs,
            )
            .await;
            return Ok(PresenceInfo::unknown(normalized, stealth_note));
        }

        let now = Instant::now();
        if let Some(info) = self.presence.get_fresh_any(&candidates, now) {
            return Ok(with_stealth_note(info, stealth_note));
        }

        let Ok(client) = self.active_client() else {
            return Ok(PresenceInfo::unknown(normalized, stealth_note));
        };
        let target_jid = Jid::from_str(&normalized).map_err(|e| {
            AppError::Validation(format!("invalid WhatsApp JID '{normalized}': {e}"))
        })?;
        if !self
            .presence
            .try_start_probe_any(&candidates, &normalized, now)
        {
            return Ok(PresenceInfo::unknown(normalized, stealth_note));
        }
        self.probe_live_presence(
            client,
            target_jid,
            normalized,
            candidates,
            wait_secs,
            stealth_note,
        )
        .await
    }

    fn is_presence_target_locked(&self, candidates: &[String]) -> bool {
        !self.chat_lock.is_unlocked()
            && candidates
                .iter()
                .any(|c| !matches!(self.store.is_chat_locked(c), Ok(false)))
    }

    fn resolve_presence_candidates(&self, normalized: &str) -> Vec<String> {
        let mut candidates = self.store.resolve_jid_equivalents(normalized);
        let norm_key = normalize_presence_jid(normalized);
        if !candidates
            .iter()
            .any(|c| normalize_presence_jid(c) == norm_key)
        {
            candidates.push(norm_key.into_owned());
        }
        candidates
    }

    async fn probe_live_presence(
        &self,
        client: Arc<Client>,
        target_jid: Jid,
        normalized: String,
        candidates: Vec<String>,
        wait_secs: PresenceWaitSecs,
        stealth_note: &str,
    ) -> AppResult<PresenceInfo> {
        let mut rx = self.presence.subscribe_updates();
        if let Err(err) = client.presence().subscribe(target_jid.clone()).await {
            warn!(
                jid = %normalized,
                %err,
                "presence subscribe failed; returning unknown to preserve zero-oracle symmetry"
            );
            return Ok(PresenceInfo::unknown(normalized, stealth_note));
        }
        let guard = PresenceUnsubscribeGuard::new(client, target_jid);
        let live = wait_for_presence_update(
            &self.presence,
            &mut rx,
            &candidates,
            wait_secs.as_duration(),
        )
        .await;
        guard.finish().await;
        if self.is_presence_target_locked(&candidates) {
            return Ok(PresenceInfo::unknown(normalized, stealth_note));
        }
        match live {
            Some(mut info) => {
                info.cached = false;
                Ok(with_stealth_note(info, stealth_note))
            }
            None => Ok(PresenceInfo::unknown(normalized, stealth_note)),
        }
    }
}

fn with_stealth_note(mut info: PresenceInfo, stealth_note: &str) -> PresenceInfo {
    if info.note.is_none() && !stealth_note.is_empty() {
        info.note = Some(stealth_note.to_string());
    }
    info
}

async fn wait_for_presence_update(
    hub: &PresenceHub,
    rx: &mut broadcast::Receiver<String>,
    candidates: &[String],
    timeout: Duration,
) -> Option<PresenceInfo> {
    let norm_candidates: Vec<String> = candidates
        .iter()
        .map(|c| normalize_presence_jid(c).into_owned())
        .collect();
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        tokio::select! {
            recv = rx.recv() => match recv {
                Ok(updated) => {
                    if norm_candidates.iter().any(|c| c == &updated)
                        && let Some(info) = hub.get_fresh_any(candidates, Instant::now())
                    {
                        return Some(info);
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    if let Some(info) = hub.get_fresh_any(candidates, Instant::now()) {
                        return Some(info);
                    }
                }
                Err(broadcast::error::RecvError::Closed) => break,
            },
            _ = tokio::time::sleep(remaining) => break,
        }
    }
    hub.get_fresh_any(candidates, Instant::now())
}

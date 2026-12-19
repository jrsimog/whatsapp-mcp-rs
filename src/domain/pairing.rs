use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};

use serde::Serialize;
use tokio::sync::watch;
use uuid::Uuid;

use crate::domain::qr::render_svg_qr;
use crate::domain::security::constant_time_eq;
use crate::error::AppResult;

/// Real-time state pushed to the single-socket browser pairing window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PairingUpdate {
    Waiting,
    Qr { svg: String, timeout_secs: u64 },
    Connected { jid: Option<String> },
    Expired,
}

/// Errors enforcing single-use token validity and single-socket exclusivity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingTokenError {
    InvalidToken,
    AlreadyCompleted,
    SocketAlreadyActive,
}

/// RAII lease releasing the exclusive WebSocket slot when dropped.
#[derive(Debug)]
pub struct SocketLease {
    flag: Arc<AtomicBool>,
}

impl Drop for SocketLease {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::SeqCst);
    }
}

#[derive(Debug, Default)]
struct TokenState {
    token: Option<String>,
    expired_relink_token: Option<String>,
    completed: bool,
}

/// Coordinates one-time browser pairing tokens, SVG QR broadcasts, and exclusive WebSocket ownership.
pub struct PairingHub {
    state: RwLock<TokenState>,
    active_socket: Arc<AtomicBool>,
    tx: watch::Sender<PairingUpdate>,
}

impl Default for PairingHub {
    fn default() -> Self {
        Self::new()
    }
}

impl PairingHub {
    pub fn new() -> Self {
        let (tx, _) = watch::channel(PairingUpdate::Waiting);
        Self {
            state: RwLock::new(TokenState::default()),
            active_socket: Arc::new(AtomicBool::new(false)),
            tx,
        }
    }

    fn read_state(&self) -> RwLockReadGuard<'_, TokenState> {
        self.state.read().unwrap_or_else(|p| p.into_inner())
    }

    fn write_state(&self) -> RwLockWriteGuard<'_, TokenState> {
        self.state.write().unwrap_or_else(|p| p.into_inner())
    }

    /// Encodes a compact SVG QR, provisions (or reuses) a one-time pairing token,
    /// and notifies any connected socket. Returns `(token, is_first_for_session)`.
    pub fn publish_qr(&self, raw_payload: &str, timeout_secs: u64) -> AppResult<(String, bool)> {
        let svg = render_svg_qr(raw_payload, 180)?;
        let (token, is_first) = {
            let mut guard = self.write_state();
            guard.completed = false;
            guard.expired_relink_token = None;
            match guard.token.clone() {
                Some(existing) => (existing, false),
                None => {
                    let fresh = Uuid::new_v4().to_string();
                    guard.token = Some(fresh.clone());
                    (fresh, true)
                }
            }
        };

        self.tx
            .send_replace(PairingUpdate::Qr { svg, timeout_secs });
        Ok((token, is_first))
    }

    /// Marks pairing complete, invalidates the token, and broadcasts `Connected`.
    pub fn mark_connected(&self, jid: Option<String>) {
        {
            let mut guard = self.write_state();
            guard.token = None;
            guard.expired_relink_token = None;
            guard.completed = true;
        }
        self.tx.send_replace(PairingUpdate::Connected { jid });
    }

    /// Marks current pairing QR batch as expired, moves the active token into a
    /// single-use relink slot (so `/qr` and `/qr/ws` reject it while `/qr/relink`
    /// can trigger a fresh pairing once), and notifies the browser UI.
    pub fn mark_expired(&self) {
        {
            let mut guard = self.write_state();
            if let Some(tok) = guard.token.take() {
                guard.expired_relink_token = Some(tok);
            }
        }
        self.tx.send_replace(PairingUpdate::Expired);
    }

    /// Resets pairing state before an in-process session relink so fresh QR codes can be served.
    pub fn reset_for_relink(&self) {
        {
            let mut guard = self.write_state();
            guard.token = None;
            guard.expired_relink_token = None;
            guard.completed = false;
        }
        self.tx.send_replace(PairingUpdate::Waiting);
    }

    /// Returns the currently active one-time pairing token, if a QR is waiting to be scanned.
    pub fn current_token(&self) -> Option<String> {
        let guard = self.read_state();
        if guard.completed {
            None
        } else {
            guard.token.clone()
        }
    }

    /// Validates whether the HTTP `/qr` request is allowed to render the pairing page.
    pub fn validate_token(&self, token: &str) -> Result<(), PairingTokenError> {
        let guard = self.read_state();
        if guard.completed {
            return Err(PairingTokenError::AlreadyCompleted);
        }
        match guard.token.as_deref() {
            Some(expected)
                if !expected.is_empty()
                    && !token.is_empty()
                    && constant_time_eq(expected, token) =>
            {
                Ok(())
            }
            _ => Err(PairingTokenError::InvalidToken),
        }
    }

    /// Validates and consumes a token for `POST /qr/relink` (accepts either the active
    /// pairing token or the single-use `expired_relink_token` from the expired `/qr` page).
    pub fn consume_relink_token(&self, token: &str) -> Result<(), PairingTokenError> {
        if token.is_empty() {
            return Err(PairingTokenError::InvalidToken);
        }
        let mut guard = self.write_state();
        if guard.completed {
            return Err(PairingTokenError::AlreadyCompleted);
        }
        if let Some(expected) = guard.token.as_deref()
            && !expected.is_empty()
            && constant_time_eq(expected, token)
        {
            guard.expired_relink_token = None;
            return Ok(());
        }
        if let Some(expired) = guard.expired_relink_token.as_deref()
            && !expired.is_empty()
            && constant_time_eq(expired, token)
        {
            guard.expired_relink_token = None;
            return Ok(());
        }
        Err(PairingTokenError::InvalidToken)
    }

    /// Validates token and atomically acquires the single exclusive WebSocket slot.
    pub fn try_acquire_socket(&self, token: &str) -> Result<SocketLease, PairingTokenError> {
        self.validate_token(token)?;
        if self
            .active_socket
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(PairingTokenError::SocketAlreadyActive);
        }
        Ok(SocketLease {
            flag: self.active_socket.clone(),
        })
    }

    pub fn subscribe(&self) -> watch::Receiver<PairingUpdate> {
        self.tx.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_reuses_and_invalidates_token_around_completion() {
        let hub = PairingHub::new();

        let (tok1, first) = hub.publish_qr("payload-1", 60).unwrap();
        assert!(first);
        assert!(hub.validate_token(&tok1).is_ok());
        assert_eq!(
            hub.validate_token("wrong"),
            Err(PairingTokenError::InvalidToken)
        );

        let (tok2, second) = hub.publish_qr("payload-2", 20).unwrap();
        assert!(!second);
        assert_eq!(tok1, tok2);

        hub.mark_connected(Some("15550001111@s.whatsapp.net".to_string()));
        assert_eq!(
            hub.validate_token(&tok1),
            Err(PairingTokenError::AlreadyCompleted)
        );
        assert!(matches!(
            &*hub.subscribe().borrow(),
            PairingUpdate::Connected { jid: Some(j) } if j == "15550001111@s.whatsapp.net"
        ));
    }

    #[test]
    fn enforces_exclusive_single_socket_and_releases_on_drop() {
        let hub = PairingHub::new();
        let (tok, _) = hub.publish_qr("payload-1", 60).unwrap();

        let lease = hub.try_acquire_socket(&tok).unwrap();
        assert_eq!(
            hub.try_acquire_socket(&tok).unwrap_err(),
            PairingTokenError::SocketAlreadyActive
        );

        drop(lease);
        assert!(hub.try_acquire_socket(&tok).is_ok());
    }

    #[test]
    fn expired_qr_token_blocks_page_and_allows_single_use_relink() {
        let hub = PairingHub::new();
        let (tok, _) = hub.publish_qr("payload-exp", 60).unwrap();

        hub.mark_expired();
        assert_eq!(
            hub.validate_token(&tok),
            Err(PairingTokenError::InvalidToken)
        );
        assert!(hub.current_token().is_none());

        // Single-use relink token works once after expiration and rejects replay.
        assert!(hub.consume_relink_token(&tok).is_ok());
        assert_eq!(
            hub.consume_relink_token(&tok),
            Err(PairingTokenError::InvalidToken)
        );
    }
}

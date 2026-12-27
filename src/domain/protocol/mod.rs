//! Protocol lifecycle state, health snapshots, backoff policy, and device identity helpers.

pub mod device;

pub use device::*;

use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Lifecycle state of the native WhatsApp protocol session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionStatus {
    Starting,
    AwaitingQr,
    AwaitingPairCode,
    AwaitingRelink,
    Connected,
    Reconnecting,
    ClientOutdated,
    LoggedOut,
    TemporaryBan,
    Error,
}

impl ConnectionStatus {
    /// Whether automated reconnection should continue in this state.
    pub fn should_reconnect(self) -> bool {
        match self {
            Self::Starting
            | Self::AwaitingQr
            | Self::AwaitingPairCode
            | Self::Connected
            | Self::Reconnecting
            | Self::Error => true,
            Self::AwaitingRelink | Self::ClientOutdated | Self::LoggedOut | Self::TemporaryBan => {
                false
            }
        }
    }
}

/// How the WhatsApp Web protocol version was obtained.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VersionSource {
    AutoSwJs,
    EnvOverride(String),
}

/// Read-only protocol version and E2EE retry diagnostics extracted from `session.db`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionHealthInfo {
    pub wa_app_version: Option<String>,
    pub wa_version_fetched_at: Option<DateTime<Utc>>,
    pub pending_e2ee_retries: u64,
}

/// Serializable point-in-time snapshot of protocol connectivity and diagnostics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthSnapshot {
    pub status: ConnectionStatus,
    pub connected_jid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connected_lid: Option<String>,
    pub version_source: VersionSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wa_app_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wa_version_fetched_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub pending_e2ee_retries: u64,
    pub app_version_fallback: bool,
    pub reconnect_attempts: u32,
    pub started_at: DateTime<Utc>,
    pub last_connected_at: Option<DateTime<Utc>>,
    pub last_event: Option<String>,
    pub last_error: Option<String>,
    pub remediation_hint: Option<String>,
    pub uptime_seconds: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stealth_presence: Option<bool>,
}

/// Thread-safe tracker updated by protocol event callbacks and exposed to `/api/health`.
#[derive(Debug, Clone)]
pub struct ProtocolHealth {
    inner: Arc<RwLock<HealthState>>,
}

#[derive(Debug)]
struct HealthState {
    status: ConnectionStatus,
    connected_jid: Option<String>,
    connected_lid: Option<String>,
    version_source: VersionSource,
    wa_app_version: Option<String>,
    wa_version_fetched_at: Option<DateTime<Utc>>,
    pending_e2ee_retries: u64,
    app_version_fallback: bool,
    reconnect_attempts: u32,
    started_at: DateTime<Utc>,
    last_connected_at: Option<DateTime<Utc>>,
    last_event: Option<String>,
    last_error: Option<String>,
    remediation_hint: Option<String>,
    stealth_presence: Option<bool>,
}

impl ProtocolHealth {
    pub fn new(version_source: VersionSource) -> Self {
        Self {
            inner: Arc::new(RwLock::new(HealthState {
                status: ConnectionStatus::Starting,
                connected_jid: None,
                connected_lid: None,
                version_source,
                wa_app_version: None,
                wa_version_fetched_at: None,
                pending_e2ee_retries: 0,
                app_version_fallback: false,
                reconnect_attempts: 0,
                started_at: Utc::now(),
                last_connected_at: None,
                last_event: None,
                last_error: None,
                remediation_hint: None,
                stealth_presence: None,
            })),
        }
    }

    fn read_state(&self) -> RwLockReadGuard<'_, HealthState> {
        self.inner.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write_state(&self) -> RwLockWriteGuard<'_, HealthState> {
        self.inner.write().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn mark_connected(&self, jid: Option<String>, app_version_fallback: bool) {
        let mut g = self.write_state();
        g.status = ConnectionStatus::Connected;
        if jid.is_some() {
            g.connected_jid = jid;
        }
        g.app_version_fallback = app_version_fallback;
        g.reconnect_attempts = 0;
        g.last_connected_at = Some(Utc::now());
        g.last_event = Some("connected".to_string());
        g.last_error = None;
        g.remediation_hint = if app_version_fallback {
            Some(
                "Connected with cached WA version fallback; check access to web.whatsapp.com/sw.js"
                    .to_string(),
            )
        } else {
            None
        };
    }

    pub fn set_connected_lid(&self, lid: Option<String>) {
        if lid.is_some() {
            let mut g = self.write_state();
            g.connected_lid = lid;
        }
    }

    pub fn set_stealth_presence(&self, stealth: bool) {
        let mut g = self.write_state();
        g.stealth_presence = Some(stealth);
    }

    pub fn update_session_health(&self, info: SessionHealthInfo) {
        let mut g = self.write_state();
        if info.wa_app_version.is_some() {
            g.wa_app_version = info.wa_app_version;
        }
        if info.wa_version_fetched_at.is_some() {
            g.wa_version_fetched_at = info.wa_version_fetched_at;
        }
        g.pending_e2ee_retries = info.pending_e2ee_retries;
        if info.pending_e2ee_retries > 0 && g.remediation_hint.is_none() {
            g.remediation_hint = Some(format!(
                "{} E2EE retry base key(s) pending in session.db; if recipients see 'Waiting for this message', restart or re-link the device.",
                info.pending_e2ee_retries
            ));
        }
    }

    pub fn mark_awaiting_qr(&self) {
        let mut g = self.write_state();
        g.status = ConnectionStatus::AwaitingQr;
        g.last_event = Some("pairing_qr_code".to_string());
        g.remediation_hint =
            Some("Scan the terminal QR code from WhatsApp -> Linked Devices".to_string());
    }

    pub fn mark_awaiting_pair_code(&self, code: &str) {
        let mut g = self.write_state();
        g.status = ConnectionStatus::AwaitingPairCode;
        g.last_event = Some(format!("pairing_code:{code}"));
        g.remediation_hint = Some(
            "Enter the pair code in WhatsApp -> Linked Devices -> Link with phone number"
                .to_string(),
        );
    }

    pub fn mark_awaiting_relink(&self, detail: impl Into<String>) {
        let mut g = self.write_state();
        g.status = ConnectionStatus::AwaitingRelink;
        g.connected_jid = None;
        g.connected_lid = None;
        g.last_event = Some("awaiting_relink".to_string());
        g.last_error = Some(detail.into());
        g.remediation_hint = Some(
            "Session requires re-linking. Trigger relink via POST /api/auth/relink or the relink_session MCP tool."
                .to_string(),
        );
    }

    pub fn mark_reconnecting(&self, reason: impl Into<String>) {
        let reason = reason.into();
        let mut g = self.write_state();
        if g.status.should_reconnect() {
            g.status = ConnectionStatus::Reconnecting;
            g.reconnect_attempts = g.reconnect_attempts.saturating_add(1);
        }
        g.last_event = Some("disconnected".to_string());
        g.last_error = Some(reason);
    }

    pub fn mark_client_outdated(&self, detail: impl Into<String>) {
        let detail = detail.into();
        let mut g = self.write_state();
        g.status = ConnectionStatus::ClientOutdated;
        g.last_event = Some("client_outdated".to_string());
        g.last_error = Some(detail);
        g.remediation_hint = Some(
            "WhatsApp rejected this client version. Update `whatsapp-rust` or set `WA_VERSION=2.x.y` and restart the daemon."
                .to_string(),
        );
    }

    pub fn mark_logged_out(&self, detail: impl Into<String>) {
        let detail = detail.into();
        let mut g = self.write_state();
        g.status = ConnectionStatus::LoggedOut;
        g.connected_jid = None;
        g.connected_lid = None;
        g.last_event = Some("logged_out".to_string());
        g.last_error = Some(detail);
        g.remediation_hint = Some(
            "Session was logged out or revoked. Remove store/session.db and re-pair via QR or --pair-phone."
                .to_string(),
        );
    }

    pub fn mark_account_locked(&self, detail: impl Into<String>) {
        let mut g = self.write_state();
        g.status = ConnectionStatus::LoggedOut;
        g.connected_jid = None;
        g.connected_lid = None;
        g.last_event = Some("account_locked".to_string());
        g.last_error = Some(detail.into());
        g.remediation_hint = Some(
            "Account is locked by WhatsApp; preserve store/session.db and resolve the lock in the official WhatsApp app."
                .to_string(),
        );
    }

    pub fn mark_temporary_ban(&self, detail: impl Into<String>) {
        let detail = detail.into();
        let mut g = self.write_state();
        g.status = ConnectionStatus::TemporaryBan;
        g.last_event = Some("temporary_ban".to_string());
        g.last_error = Some(detail);
        g.remediation_hint = Some(
            "Account received a temporary restriction from WhatsApp; stop retries and wait until the ban expires."
                .to_string(),
        );
    }

    pub fn mark_error(&self, event: &str, detail: impl Into<String>) {
        let mut g = self.write_state();
        g.status = ConnectionStatus::Error;
        g.last_event = Some(event.to_string());
        g.last_error = Some(detail.into());
    }

    pub fn record_event(&self, event: &str) {
        let mut g = self.write_state();
        g.last_event = Some(event.to_string());
    }

    pub fn snapshot(&self) -> HealthSnapshot {
        let g = self.read_state();
        let secs = Utc::now().signed_duration_since(g.started_at).num_seconds();
        let uptime_seconds = u64::try_from(secs.max(0)).unwrap_or(0);
        HealthSnapshot {
            status: g.status,
            connected_jid: g.connected_jid.clone(),
            connected_lid: g.connected_lid.clone(),
            version_source: g.version_source.clone(),
            wa_app_version: g.wa_app_version.clone(),
            wa_version_fetched_at: g.wa_version_fetched_at,
            pending_e2ee_retries: g.pending_e2ee_retries,
            app_version_fallback: g.app_version_fallback,
            reconnect_attempts: g.reconnect_attempts,
            started_at: g.started_at,
            last_connected_at: g.last_connected_at,
            last_event: g.last_event.clone(),
            last_error: g.last_error.clone(),
            remediation_hint: g.remediation_hint.clone(),
            uptime_seconds,
            stealth_presence: g.stealth_presence,
        }
    }
}

/// Bounded exponential backoff policy for supervisory reconnect loops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackoffPolicy {
    pub base_secs: u64,
    pub max_secs: u64,
}

impl Default for BackoffPolicy {
    fn default() -> Self {
        Self {
            base_secs: 2,
            max_secs: 120,
        }
    }
}

impl BackoffPolicy {
    /// Computes delay for zero-based `attempt` (`base * 2^attempt`, capped at `max_secs`).
    pub fn delay_for(&self, attempt: u32) -> Duration {
        let factor = 1u64.checked_shl(attempt.min(16)).unwrap_or(u64::MAX);
        let secs = self.base_secs.saturating_mul(factor).min(self.max_secs);
        Duration::from_secs(secs)
    }

    pub fn should_reconnect(&self, status: ConnectionStatus) -> bool {
        status.should_reconnect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_scales_exponentially_and_caps() {
        let policy = BackoffPolicy {
            base_secs: 2,
            max_secs: 60,
        };
        assert_eq!(policy.delay_for(0), Duration::from_secs(2));
        assert_eq!(policy.delay_for(1), Duration::from_secs(4));
        assert_eq!(policy.delay_for(2), Duration::from_secs(8));
        assert_eq!(policy.delay_for(10), Duration::from_secs(60));
    }

    #[test]
    fn health_tracks_terminal_states_and_remediation() {
        let health = ProtocolHealth::new(VersionSource::AutoSwJs);
        assert_eq!(health.snapshot().status, ConnectionStatus::Starting);

        health.mark_reconnecting("socket closed");
        assert_eq!(health.snapshot().reconnect_attempts, 1);
        assert!(health.snapshot().status.should_reconnect());

        health.mark_connected(Some("15550001111@s.whatsapp.net".into()), false);
        let snap = health.snapshot();
        assert_eq!(snap.status, ConnectionStatus::Connected);
        assert_eq!(snap.reconnect_attempts, 0);

        health.mark_client_outdated("405 client outdated");
        let snap = health.snapshot();
        assert_eq!(snap.status, ConnectionStatus::ClientOutdated);
        assert!(!snap.status.should_reconnect());
        assert!(snap.remediation_hint.unwrap().contains("WA_VERSION"));

        health.mark_logged_out("device removed");
        assert!(!health.snapshot().status.should_reconnect());
    }
}

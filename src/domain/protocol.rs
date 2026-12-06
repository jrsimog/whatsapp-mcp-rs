use std::sync::{Arc, RwLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use whatsapp_rust::waproto::whatsapp::device_props::PlatformType;

use crate::error::{AppError, AppResult};

/// Parsed WhatsApp Web client version tuple `(major, minor, patch)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaVersion(pub u32, pub u32, pub u32);

impl WaVersion {
    /// Parses a dotted WA Web version string such as `"2.3000.1027868167"`.
    pub fn parse(raw: &str) -> AppResult<Self> {
        let trimmed = raw.trim();
        let parts: Vec<&str> = trimmed.split('.').collect();
        if parts.len() != 3 {
            return Err(AppError::Validation(format!(
                "invalid WA version '{trimmed}': expected MAJOR.MINOR.PATCH"
            )));
        }

        let major = parts[0]
            .parse::<u32>()
            .map_err(|_| AppError::Validation(format!("invalid major version in '{trimmed}'")))?;
        let minor = parts[1]
            .parse::<u32>()
            .map_err(|_| AppError::Validation(format!("invalid minor version in '{trimmed}'")))?;
        let patch = parts[2]
            .parse::<u32>()
            .map_err(|_| AppError::Validation(format!("invalid patch version in '{trimmed}'")))?;

        Ok(Self(major, minor, patch))
    }

    pub fn as_tuple(self) -> (u32, u32, u32) {
        (self.0, self.1, self.2)
    }
}

/// Device platform icon displayed under WhatsApp -> Linked Devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DevicePlatform {
    #[default]
    Desktop,
    Chrome,
    Firefox,
    Safari,
    Edge,
    Opera,
    Catalina,
}

impl DevicePlatform {
    pub fn parse(raw: &str) -> AppResult<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "desktop" => Ok(Self::Desktop),
            "chrome" => Ok(Self::Chrome),
            "firefox" => Ok(Self::Firefox),
            "safari" => Ok(Self::Safari),
            "edge" => Ok(Self::Edge),
            "opera" => Ok(Self::Opera),
            "catalina" | "macos" => Ok(Self::Catalina),
            other => Err(AppError::Validation(format!(
                "unsupported device platform '{other}': expected one of desktop, chrome, firefox, safari, edge, opera, catalina"
            ))),
        }
    }

    pub fn to_wa_platform_type(self) -> PlatformType {
        match self {
            Self::Desktop => PlatformType::DESKTOP,
            Self::Chrome => PlatformType::CHROME,
            Self::Firefox => PlatformType::FIREFOX,
            Self::Safari => PlatformType::SAFARI,
            Self::Edge => PlatformType::EDGE,
            Self::Opera => PlatformType::OPERA,
            Self::Catalina => PlatformType::CATALINA,
        }
    }
}

/// Lifecycle state of the native WhatsApp protocol session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionStatus {
    Starting,
    AwaitingQr,
    AwaitingPairCode,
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
        !matches!(
            self,
            Self::ClientOutdated | Self::LoggedOut | Self::TemporaryBan
        )
    }
}

/// How the WhatsApp Web protocol version was obtained.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VersionSource {
    AutoSwJs,
    EnvOverride(String),
}

/// Serializable point-in-time snapshot of protocol connectivity and diagnostics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthSnapshot {
    pub status: ConnectionStatus,
    pub connected_jid: Option<String>,
    pub version_source: VersionSource,
    pub app_version_fallback: bool,
    pub reconnect_attempts: u32,
    pub started_at: DateTime<Utc>,
    pub last_connected_at: Option<DateTime<Utc>>,
    pub last_event: Option<String>,
    pub last_error: Option<String>,
    pub remediation_hint: Option<String>,
    pub uptime_seconds: u64,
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
    version_source: VersionSource,
    app_version_fallback: bool,
    reconnect_attempts: u32,
    started_at: DateTime<Utc>,
    last_connected_at: Option<DateTime<Utc>>,
    last_event: Option<String>,
    last_error: Option<String>,
    remediation_hint: Option<String>,
}

impl ProtocolHealth {
    pub fn new(version_source: VersionSource) -> Self {
        Self {
            inner: Arc::new(RwLock::new(HealthState {
                status: ConnectionStatus::Starting,
                connected_jid: None,
                version_source,
                app_version_fallback: false,
                reconnect_attempts: 0,
                started_at: Utc::now(),
                last_connected_at: None,
                last_event: None,
                last_error: None,
                remediation_hint: None,
            })),
        }
    }

    pub fn mark_connected(&self, jid: Option<String>, app_version_fallback: bool) {
        let mut g = self.inner.write().expect("health lock poisoned");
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

    pub fn mark_awaiting_qr(&self) {
        let mut g = self.inner.write().expect("health lock poisoned");
        g.status = ConnectionStatus::AwaitingQr;
        g.last_event = Some("pairing_qr_code".to_string());
        g.remediation_hint =
            Some("Scan the terminal QR code from WhatsApp -> Linked Devices".to_string());
    }

    pub fn mark_awaiting_pair_code(&self, code: &str) {
        let mut g = self.inner.write().expect("health lock poisoned");
        g.status = ConnectionStatus::AwaitingPairCode;
        g.last_event = Some(format!("pairing_code:{code}"));
        g.remediation_hint = Some(
            "Enter the pair code in WhatsApp -> Linked Devices -> Link with phone number"
                .to_string(),
        );
    }

    pub fn mark_reconnecting(&self, reason: impl Into<String>) {
        let reason = reason.into();
        let mut g = self.inner.write().expect("health lock poisoned");
        if g.status.should_reconnect() {
            g.status = ConnectionStatus::Reconnecting;
            g.reconnect_attempts = g.reconnect_attempts.saturating_add(1);
        }
        g.last_event = Some("disconnected".to_string());
        g.last_error = Some(reason);
    }

    pub fn mark_client_outdated(&self, detail: impl Into<String>) {
        let detail = detail.into();
        let mut g = self.inner.write().expect("health lock poisoned");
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
        let mut g = self.inner.write().expect("health lock poisoned");
        g.status = ConnectionStatus::LoggedOut;
        g.connected_jid = None;
        g.last_event = Some("logged_out".to_string());
        g.last_error = Some(detail);
        g.remediation_hint = Some(
            "Session was logged out or revoked. Remove store/session.db and re-pair via QR or --pair-phone."
                .to_string(),
        );
    }

    pub fn mark_temporary_ban(&self, detail: impl Into<String>) {
        let detail = detail.into();
        let mut g = self.inner.write().expect("health lock poisoned");
        g.status = ConnectionStatus::TemporaryBan;
        g.last_event = Some("temporary_ban".to_string());
        g.last_error = Some(detail);
        g.remediation_hint = Some(
            "Account received a temporary restriction from WhatsApp; stop retries and wait until the ban expires."
                .to_string(),
        );
    }

    pub fn mark_error(&self, event: &str, detail: impl Into<String>) {
        let mut g = self.inner.write().expect("health lock poisoned");
        g.status = ConnectionStatus::Error;
        g.last_event = Some(event.to_string());
        g.last_error = Some(detail.into());
    }

    pub fn record_event(&self, event: &str) {
        let mut g = self.inner.write().expect("health lock poisoned");
        g.last_event = Some(event.to_string());
    }

    pub fn snapshot(&self) -> HealthSnapshot {
        let g = self.inner.read().expect("health lock poisoned");
        let uptime_seconds = Utc::now()
            .signed_duration_since(g.started_at)
            .num_seconds()
            .max(0) as u64;
        HealthSnapshot {
            status: g.status,
            connected_jid: g.connected_jid.clone(),
            version_source: g.version_source.clone(),
            app_version_fallback: g.app_version_fallback,
            reconnect_attempts: g.reconnect_attempts,
            started_at: g.started_at,
            last_connected_at: g.last_connected_at,
            last_event: g.last_event.clone(),
            last_error: g.last_error.clone(),
            remediation_hint: g.remediation_hint.clone(),
            uptime_seconds,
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
    fn parses_valid_and_invalid_wa_versions() {
        let v = WaVersion::parse("2.3000.1027868167").unwrap();
        assert_eq!(v.as_tuple(), (2, 3000, 1027868167));

        assert!(WaVersion::parse("2.3000").is_err());
        assert!(WaVersion::parse("2.abc.1").is_err());
        assert!(WaVersion::parse("").is_err());
    }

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

    #[test]
    fn parses_supported_device_platforms() {
        assert_eq!(
            DevicePlatform::parse("Desktop").unwrap(),
            DevicePlatform::Desktop
        );
        assert_eq!(
            DevicePlatform::parse("CHROME").unwrap(),
            DevicePlatform::Chrome
        );
        assert_eq!(
            DevicePlatform::parse("macos").unwrap(),
            DevicePlatform::Catalina
        );
        assert_eq!(
            DevicePlatform::Desktop.to_wa_platform_type(),
            PlatformType::DESKTOP
        );
        assert!(DevicePlatform::parse("toaster").is_err());
    }
}

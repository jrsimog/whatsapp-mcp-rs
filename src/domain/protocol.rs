use std::sync::{Arc, RwLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use whatsapp_rust::waproto::whatsapp::device_props::PlatformType;

use crate::error::{AppError, AppResult};

/// Default base device label shown in WhatsApp -> Linked Devices.
pub const DEFAULT_DEVICE_NAME: &str = "whatsapp-mcp-rs";

/// Maximum characters taken from the auto-detected host name for `[tag]`.
pub const AUTO_HOST_TAG_MAX_LEN: usize = 4;

/// Maximum characters allowed for an explicit `--device-tag` override.
pub const CUSTOM_DEVICE_TAG_MAX_LEN: usize = 12;

/// Sanitizes a hostname or custom tag into a compact lowercase token.
pub fn format_device_tag(raw: &str, max_len: usize) -> Option<String> {
    let short = raw.trim().split('.').next().unwrap_or("");
    let tag: String = short
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(max_len)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if tag.is_empty() { None } else { Some(tag) }
}

/// Human-readable OS display label matching WhatsApp Linked Devices conventions.
pub fn current_os_display_name() -> &'static str {
    match std::env::consts::OS {
        "linux" => "Linux",
        "macos" => "macOS",
        "windows" => "Windows",
        "freebsd" => "FreeBSD",
        other => other,
    }
}

/// Resolves the device label shown in WhatsApp -> Linked Devices using the current OS.
///
/// - Default (neither `--device-name` nor `--device-tag`): `whatsapp-mcp-rs (<OS>) [<4-char-host>]`
///   (for example `whatsapp-mcp-rs (Linux) [work]` or `whatsapp-mcp-rs (macOS) [lab]`).
/// - `--device-tag <tag>`: appends `[<tag>]`; pass `""` or `"none"` to omit the bracket tag.
/// - `--device-name <name>` without `--device-tag`: uses `<name>` verbatim.
/// - `--device-name <name>` with `--device-tag <tag>`: formats `<name> [<tag>]`.
pub fn resolve_device_name(
    custom_name: Option<&str>,
    custom_tag: Option<&str>,
    detected_hostname: Option<&str>,
) -> String {
    resolve_device_name_with_os(
        custom_name,
        custom_tag,
        detected_hostname,
        Some(current_os_display_name()),
    )
}

/// Pure testable variant of [`resolve_device_name`] accepting an explicit OS display label.
pub fn resolve_device_name_with_os(
    custom_name: Option<&str>,
    custom_tag: Option<&str>,
    detected_hostname: Option<&str>,
    os_name: Option<&str>,
) -> String {
    let explicit_name = custom_name.map(str::trim).filter(|s| !s.is_empty());
    let base = match explicit_name {
        Some(name) => name.to_string(),
        None => match os_name.map(str::trim).filter(|s| !s.is_empty()) {
            Some(os) => format!("{DEFAULT_DEVICE_NAME} ({os})"),
            None => DEFAULT_DEVICE_NAME.to_string(),
        },
    };

    if let Some(raw_tag) = custom_tag {
        let trimmed = raw_tag.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
            return base;
        }
        return match format_device_tag(trimmed, CUSTOM_DEVICE_TAG_MAX_LEN) {
            Some(tag) => format!("{base} [{tag}]"),
            None => base,
        };
    }

    if explicit_name.is_some() {
        return base;
    }

    match detected_hostname.and_then(|h| format_device_tag(h, AUTO_HOST_TAG_MAX_LEN)) {
        Some(tag) => format!("{base} [{tag}]"),
        None => base,
    }
}

/// Best-effort local hostname detection without extra external crates.
pub fn detect_system_hostname() -> Option<String> {
    if let Ok(content) = std::fs::read_to_string("/etc/hostname") {
        let trimmed = content.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    for var in ["HOSTNAME", "COMPUTERNAME"] {
        if let Ok(val) = std::env::var(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    std::process::Command::new("hostname")
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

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

/// Read-only protocol version & E2EE retry diagnostics extracted from `session.db`.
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

    pub fn set_connected_lid(&self, lid: Option<String>) {
        if lid.is_some() {
            let mut g = self.inner.write().expect("health lock poisoned");
            g.connected_lid = lid;
        }
    }

    pub fn update_session_health(&self, info: SessionHealthInfo) {
        let mut g = self.inner.write().expect("health lock poisoned");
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

    #[test]
    fn resolves_device_name_with_auto_host_tag_and_overrides() {
        assert_eq!(
            format_device_tag("LAB", AUTO_HOST_TAG_MAX_LEN).as_deref(),
            Some("lab")
        );
        assert_eq!(
            format_device_tag("workstation.example.local", AUTO_HOST_TAG_MAX_LEN).as_deref(),
            Some("work")
        );
        assert_eq!(format_device_tag("---", AUTO_HOST_TAG_MAX_LEN), None);

        assert_eq!(
            resolve_device_name_with_os(None, None, Some("LAB"), Some("macOS")),
            "whatsapp-mcp-rs (macOS) [lab]"
        );
        assert_eq!(
            resolve_device_name_with_os(None, None, Some("workstation"), Some("Linux")),
            "whatsapp-mcp-rs (Linux) [work]"
        );
        assert_eq!(
            resolve_device_name_with_os(None, None, None, Some("Windows")),
            "whatsapp-mcp-rs (Windows)"
        );
        assert_eq!(
            resolve_device_name_with_os(None, None, None, None),
            "whatsapp-mcp-rs"
        );
        assert_eq!(
            resolve_device_name_with_os(None, Some("dev"), Some("workstation"), Some("Linux")),
            "whatsapp-mcp-rs (Linux) [dev]"
        );
        assert_eq!(
            resolve_device_name_with_os(None, Some("none"), Some("workstation"), Some("Linux")),
            "whatsapp-mcp-rs (Linux)"
        );
        assert_eq!(
            resolve_device_name_with_os(None, Some(""), Some("workstation"), Some("Linux")),
            "whatsapp-mcp-rs (Linux)"
        );
        assert_eq!(
            resolve_device_name_with_os(
                Some("CustomBot"),
                None,
                Some("workstation"),
                Some("Linux")
            ),
            "CustomBot"
        );
        assert_eq!(
            resolve_device_name_with_os(
                Some("CustomBot"),
                Some("home"),
                Some("workstation"),
                Some("Linux")
            ),
            "CustomBot [home]"
        );
    }
}

use std::collections::HashSet;
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use crate::domain::browser::BrowserChoice;
use crate::error::{AppError, AppResult};

/// Concrete QR presentation mode after resolving [`QrMode::Auto`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectiveQrMode {
    Web,
    Terminal,
    None,
}

/// How QR pairing codes are presented to the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QrMode {
    #[default]
    Web,
    Auto,
    Terminal,
    None,
}

impl QrMode {
    pub fn parse(raw: &str) -> AppResult<Self> {
        raw.parse()
    }

    pub fn resolve_with_gui(self, has_gui: bool) -> EffectiveQrMode {
        match self {
            Self::Auto if has_gui => EffectiveQrMode::Web,
            Self::Auto => EffectiveQrMode::None,
            Self::Web => EffectiveQrMode::Web,
            Self::Terminal => EffectiveQrMode::Terminal,
            Self::None => EffectiveQrMode::None,
        }
    }

    pub fn resolve(self) -> EffectiveQrMode {
        match self {
            Self::Auto => self.resolve_with_gui(has_graphical_session()),
            Self::Web => EffectiveQrMode::Web,
            Self::Terminal => EffectiveQrMode::Terminal,
            Self::None => EffectiveQrMode::None,
        }
    }
}

impl FromStr for QrMode {
    type Err = AppError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "web" | "browser" => Ok(Self::Web),
            "terminal" | "tty" => Ok(Self::Terminal),
            "none" | "off" => Ok(Self::None),
            other => Err(AppError::Validation(format!(
                "unsupported qr mode '{other}': expected auto, web, terminal, or none"
            ))),
        }
    }
}

fn has_non_empty_env(value: Option<&str>) -> bool {
    value.is_some_and(|raw| !raw.trim().is_empty())
}

/// Evaluates whether a graphical session is available from environment variables.
///
/// On Linux, requires a non-empty `DISPLAY` or `WAYLAND_DISPLAY`.
/// On macOS and Windows, returns `true` unless `SSH_CONNECTION` or `SSH_TTY` is set.
pub fn has_graphical_session_from_env(
    display: Option<&str>,
    wayland_display: Option<&str>,
    ssh_connection: Option<&str>,
    ssh_tty: Option<&str>,
) -> bool {
    #[cfg(target_os = "linux")]
    {
        let _ = (ssh_connection, ssh_tty);
        has_non_empty_env(display) || has_non_empty_env(wayland_display)
    }
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        let _ = (display, wayland_display);
        !has_non_empty_env(ssh_connection) && !has_non_empty_env(ssh_tty)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = (ssh_connection, ssh_tty);
        has_non_empty_env(display) || has_non_empty_env(wayland_display)
    }
}

/// Detects whether the current process has a graphical desktop session.
pub fn has_graphical_session() -> bool {
    let display = std::env::var("DISPLAY").ok();
    let wayland_display = std::env::var("WAYLAND_DISPLAY").ok();
    let ssh_connection = std::env::var("SSH_CONNECTION").ok();
    let ssh_tty = std::env::var("SSH_TTY").ok();
    has_graphical_session_from_env(
        display.as_deref(),
        wayland_display.as_deref(),
        ssh_connection.as_deref(),
        ssh_tty.as_deref(),
    )
}

/// Functional categories of MCP tools that can be selectively enabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Toolset {
    Core,
    Messaging,
    Media,
    Admin,
    Groups,
    Contacts,
    Business,
    Automation,
}

impl Toolset {
    pub fn parse_one(raw: &str) -> AppResult<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "core" => Ok(Self::Core),
            "messaging" | "send" => Ok(Self::Messaging),
            "media" => Ok(Self::Media),
            "admin" | "message_admin" => Ok(Self::Admin),
            "groups" | "group" => Ok(Self::Groups),
            "contacts" | "profile" | "social" => Ok(Self::Contacts),
            "business" | "catalog" | "labels" => Ok(Self::Business),
            "automation" | "scheduler" | "outbox" => Ok(Self::Automation),
            other => Err(AppError::Validation(format!(
                "unsupported toolset '{other}': expected default, lean, all, core, messaging, media, admin, groups, contacts, business, or automation"
            ))),
        }
    }
}

/// Active toolset filter parsed from `--toolsets` / `WA_MCP_TOOLSETS`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolsetsFilter {
    enabled: HashSet<Toolset>,
    lean_preset: bool,
}

impl Default for ToolsetsFilter {
    fn default() -> Self {
        Self::default_enabled()
    }
}

impl ToolsetsFilter {
    /// Default balanced toolsets enabled out of the box (`core`, `messaging`, `media`, `admin`).
    /// Extended toolsets (`groups`, `contacts`, `business`) are opt-in via `--toolsets`.
    pub fn default_enabled() -> Self {
        let mut enabled = HashSet::new();
        enabled.insert(Toolset::Core);
        enabled.insert(Toolset::Messaging);
        enabled.insert(Toolset::Media);
        enabled.insert(Toolset::Admin);
        Self {
            enabled,
            lean_preset: false,
        }
    }

    /// Ultra-compact 14-tool daily profile minimizing LLM context token overhead
    /// (use `discover_tools` to inspect any disabled toolset on demand).
    pub fn lean() -> Self {
        let mut enabled = HashSet::new();
        enabled.insert(Toolset::Core);
        enabled.insert(Toolset::Messaging);
        enabled.insert(Toolset::Media);
        Self {
            enabled,
            lean_preset: true,
        }
    }

    /// Enables every toolset including opt-in `groups`, `contacts`, `business`, and `automation`.
    pub fn all() -> Self {
        let mut enabled = Self::default_enabled().enabled;
        enabled.insert(Toolset::Groups);
        enabled.insert(Toolset::Contacts);
        enabled.insert(Toolset::Business);
        enabled.insert(Toolset::Automation);
        Self {
            enabled,
            lean_preset: false,
        }
    }

    pub fn is_lean(&self) -> bool {
        self.lean_preset
    }

    pub fn parse(raw: &str) -> AppResult<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("default") {
            return Ok(Self::default_enabled());
        }
        if trimmed.eq_ignore_ascii_case("lean") || trimmed.eq_ignore_ascii_case("compact") {
            return Ok(Self::lean());
        }
        if trimmed.eq_ignore_ascii_case("all") {
            return Ok(Self::all());
        }
        let mut enabled = HashSet::new();
        let mut lean_preset = false;
        for part in trimmed.split(',') {
            let p = part.trim();
            if p.is_empty() {
                continue;
            }
            if p.eq_ignore_ascii_case("all") {
                return Ok(Self::all());
            }
            if p.eq_ignore_ascii_case("lean") || p.eq_ignore_ascii_case("compact") {
                enabled.extend(Self::lean().enabled);
                lean_preset = true;
                continue;
            }
            if p.eq_ignore_ascii_case("default") {
                enabled.extend(Self::default_enabled().enabled);
                lean_preset = false;
                continue;
            }
            enabled.insert(Toolset::parse_one(p)?);
        }
        if enabled.is_empty() {
            return Err(AppError::Validation(
                "at least one toolset must be specified".to_string(),
            ));
        }
        Ok(Self {
            enabled,
            lean_preset,
        })
    }

    pub fn includes(&self, toolset: Toolset) -> bool {
        self.enabled.contains(&toolset)
    }
}

/// Default non-colliding loopback API bind address (`18785`).
pub const DEFAULT_API_BIND: &str = "127.0.0.1:18785";
/// Default base URL matching [`DEFAULT_API_BIND`].
pub const DEFAULT_API_URL: &str = "http://127.0.0.1:18785";

/// Runtime configuration shared by daemon and MCP subcommands.
#[derive(Clone)]
pub struct AppConfig {
    pub store_dir: PathBuf,
    pub api_bind: String,
    pub api_url: String,
    pub strict_port: bool,
    pub api_token: Option<String>,
    pub read_only_api_token: Option<String>,
    pub wa_version: Option<String>,
    pub pair_phone: Option<String>,
    pub device_name: String,
    pub device_platform: String,
    pub qr_mode: QrMode,
    pub browser: BrowserChoice,
    pub browser_bin: Option<PathBuf>,
    pub read_only: bool,
    pub allow_recipients: Option<String>,
    pub allow_chats: Option<String>,
    pub send_dirs: Option<String>,
    pub confirm_send: bool,
    pub scrub_inbound: bool,
    pub max_sends_per_minute: Option<u32>,
    pub max_sends_per_day: Option<u32>,
    pub kill_switch: bool,
    pub send_jitter_ms: Option<u64>,
    pub max_media_mb: Option<u64>,
    pub media_retention_days: u32,
    pub auto_reject_calls: bool,
    pub dedup_window_secs: Option<u64>,
    pub stealth_presence: bool,
    pub auto_relink_on_logout: Option<bool>,
    pub toolsets: String,
    pub enable_http_mcp: bool,
}

impl AppConfig {
    /// Path to `whatsapp-rust` Signal/device state database.
    pub fn session_db_path(&self) -> PathBuf {
        self.store_dir.join("session.db")
    }

    /// Path to the FTS5-indexed message/chat/contact database.
    pub fn messages_db_path(&self) -> PathBuf {
        self.store_dir.join("messages.db")
    }

    /// Directory where downloaded media files are saved.
    pub fn media_dir(&self) -> PathBuf {
        self.store_dir.join("media")
    }

    /// Local browser-facing base URL built from `api_bind` (maps `0.0.0.0` -> `127.0.0.1`).
    pub fn local_browser_base_url(&self) -> String {
        if let Some((host, port)) = self.api_bind.rsplit_once(':') {
            let clean_host = match host {
                "0.0.0.0" | "::" | "[::]" => "127.0.0.1",
                h => h,
            };
            format!("http://{clean_host}:{port}")
        } else {
            self.api_url.clone()
        }
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            store_dir: PathBuf::from("./store"),
            api_bind: DEFAULT_API_BIND.to_string(),
            api_url: DEFAULT_API_URL.to_string(),
            strict_port: false,
            api_token: None,
            read_only_api_token: None,
            wa_version: None,
            pair_phone: None,
            device_name: crate::domain::protocol::resolve_device_name(
                None,
                None,
                crate::domain::protocol::detect_system_hostname().as_deref(),
            ),
            device_platform: "desktop".to_string(),
            qr_mode: QrMode::Web,
            browser: BrowserChoice::Auto,
            browser_bin: None,
            read_only: false,
            allow_recipients: None,
            allow_chats: None,
            send_dirs: None,
            confirm_send: false,
            scrub_inbound: true,
            max_sends_per_minute: None,
            max_sends_per_day: None,
            kill_switch: false,
            send_jitter_ms: None,
            max_media_mb: Some(crate::domain::security::DEFAULT_MAX_MEDIA_MB),
            media_retention_days: 0,
            auto_reject_calls: false,
            dedup_window_secs: None,
            stealth_presence: true,
            auto_relink_on_logout: None,
            toolsets: "default".to_string(),
            enable_http_mcp: true,
        }
    }
}

impl fmt::Debug for AppConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppConfig")
            .field("store_dir", &self.store_dir)
            .field("api_bind", &self.api_bind)
            .field("api_url", &self.api_url)
            .field("strict_port", &self.strict_port)
            .field("api_token", &self.api_token.as_ref().map(|_| "[REDACTED]"))
            .field(
                "read_only_api_token",
                &self.read_only_api_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("wa_version", &self.wa_version)
            .field("pair_phone", &self.pair_phone)
            .field("device_name", &self.device_name)
            .field("device_platform", &self.device_platform)
            .field("qr_mode", &self.qr_mode)
            .field("browser", &self.browser)
            .field("browser_bin", &self.browser_bin)
            .field("read_only", &self.read_only)
            .field("allow_recipients", &self.allow_recipients)
            .field("allow_chats", &self.allow_chats)
            .field("send_dirs", &self.send_dirs)
            .field("confirm_send", &self.confirm_send)
            .field("scrub_inbound", &self.scrub_inbound)
            .field("max_sends_per_minute", &self.max_sends_per_minute)
            .field("max_sends_per_day", &self.max_sends_per_day)
            .field("kill_switch", &self.kill_switch)
            .field("send_jitter_ms", &self.send_jitter_ms)
            .field("max_media_mb", &self.max_media_mb)
            .field("media_retention_days", &self.media_retention_days)
            .field("auto_reject_calls", &self.auto_reject_calls)
            .field("dedup_window_secs", &self.dedup_window_secs)
            .field("stealth_presence", &self.stealth_presence)
            .field("auto_relink_on_logout", &self.auto_relink_on_logout)
            .field("toolsets", &self.toolsets)
            .field("enable_http_mcp", &self.enable_http_mcp)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toolsets_parse_combines_lean_with_additional_sets() {
        let parsed = ToolsetsFilter::parse("lean,automation").unwrap();
        assert!(parsed.is_lean());
        assert!(parsed.includes(Toolset::Core));
        assert!(parsed.includes(Toolset::Messaging));
        assert!(parsed.includes(Toolset::Media));
        assert!(parsed.includes(Toolset::Automation));
        assert!(!parsed.includes(Toolset::Admin));
        assert!(!parsed.includes(Toolset::Groups));
    }

    #[test]
    fn app_config_debug_redacts_api_tokens() {
        let cfg = AppConfig {
            api_token: Some("secret-admin-tok".to_string()),
            read_only_api_token: Some("secret-ro-tok".to_string()),
            ..AppConfig::default()
        };
        let rendered = format!("{cfg:?}");
        assert!(!rendered.contains("secret-admin-tok"));
        assert!(!rendered.contains("secret-ro-tok"));
        assert!(rendered.contains("[REDACTED]"));
    }
}

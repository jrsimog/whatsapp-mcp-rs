use std::collections::HashSet;
use std::path::PathBuf;

use crate::domain::browser::BrowserChoice;
use crate::error::{AppError, AppResult};

/// How QR pairing codes are presented to the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QrMode {
    #[default]
    Web,
    Terminal,
    None,
}

impl QrMode {
    pub fn parse(raw: &str) -> AppResult<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "web" | "browser" => Ok(Self::Web),
            "terminal" | "tty" => Ok(Self::Terminal),
            "none" | "off" => Ok(Self::None),
            other => Err(AppError::Validation(format!(
                "unsupported qr mode '{other}': expected web, terminal, or none"
            ))),
        }
    }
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
        for part in trimmed.split(',') {
            let p = part.trim();
            if p.is_empty() {
                continue;
            }
            if p.eq_ignore_ascii_case("all") {
                return Ok(Self::all());
            }
            if p.eq_ignore_ascii_case("lean") || p.eq_ignore_ascii_case("compact") {
                return Ok(Self::lean());
            }
            if p.eq_ignore_ascii_case("default") {
                enabled.extend(Self::default_enabled().enabled);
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
            lean_preset: false,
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
#[derive(Debug, Clone)]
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
            toolsets: "default".to_string(),
            enable_http_mcp: true,
        }
    }
}

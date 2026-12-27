//! CLI argument structs and subcommands for `whatsapp-mcp-rs`.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

use whatsapp_mcp_rs::config::DEFAULT_API_BIND;
use whatsapp_mcp_rs::domain::browser::DEFAULT_BROWSER;
use whatsapp_mcp_rs::domain::chat_lock::DEFAULT_UNLOCK_TTL_SECS;

#[derive(Debug, Parser)]
#[command(
    name = "whatsapp-mcp-rs",
    version,
    about = "High-performance native Rust WhatsApp daemon and MCP server"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Args)]
pub struct DaemonCliArgs {
    /// Directory holding `session.db`, `messages.db`, `.api_token`, and downloaded media.
    #[arg(long, env = "WA_MCP_STORE_DIR", default_value = "./store")]
    pub store_dir: PathBuf,
    /// Socket bind address for the local control HTTP API.
    #[arg(long, env = "WA_MCP_API_BIND", default_value = DEFAULT_API_BIND)]
    pub api_bind: String,
    /// Fail instead of falling back to an ephemeral free port if `api_bind` is occupied.
    #[arg(long, env = "WA_MCP_STRICT_PORT", default_value_t = false)]
    pub strict_port: bool,
    /// Optional bearer token protecting `/api/*` and `/mcp` (defaults to `store/.api_token`).
    #[arg(long, env = "WA_MCP_API_TOKEN")]
    pub api_token: Option<String>,
    /// Optional secondary bearer token granting hard read-only access to `/api/*` and `/mcp`.
    #[arg(long, env = "WA_MCP_READ_ONLY_API_TOKEN")]
    pub read_only_api_token: Option<String>,
    /// Optional WhatsApp Web version override (`MAJOR.MINOR.PATCH`).
    #[arg(long, env = "WA_VERSION")]
    pub wa_version: Option<String>,
    /// Optional phone number (digits with country code) to pair via code instead of QR.
    #[arg(long, env = "WA_PAIR_PHONE")]
    pub pair_phone: Option<String>,
    /// Device name shown in WhatsApp -> Linked Devices (defaults to `whatsapp-mcp-rs (<OS>) [<4-char-host>]`).
    #[arg(long, env = "WA_DEVICE_NAME")]
    pub device_name: Option<String>,
    /// Optional device tag appended as `[tag]` (defaults to first 4 chars of hostname; set `none` or `""` to omit).
    #[arg(long, env = "WA_DEVICE_TAG")]
    pub device_tag: Option<String>,
    /// Linked Device icon/platform (desktop, chrome, firefox, safari, edge, opera, catalina).
    #[arg(long, env = "WA_DEVICE_PLATFORM", default_value = "desktop")]
    pub device_platform: String,
    /// How pairing QR codes are displayed (`web`, `terminal`, `none`, or `auto`).
    #[arg(long, env = "WA_QR_MODE", default_value = "web")]
    pub qr_mode: String,
    /// Browser used to open local pairing and secure-unlock windows (`auto`, `chrome`, `chromium`, `brave`, `edge`, `firefox`, `safari`, `system`).
    #[arg(long, env = "WA_BROWSER", default_value = DEFAULT_BROWSER)]
    pub browser: String,
    /// Optional explicit path to a browser binary (Chrome/Chromium/Brave/Edge/Firefox).
    #[arg(long, alias = "chrome-bin", env = "WA_BROWSER_BIN")]
    pub browser_bin: Option<PathBuf>,
    /// Reject all mutating `/api/*` and `/mcp` write actions cleanly.
    #[arg(long, env = "WA_MCP_READ_ONLY", default_value_t = false)]
    pub read_only: bool,
    /// Comma-separated list of permitted recipient phone numbers or JIDs.
    #[arg(long, env = "WA_ALLOW_RECIPIENTS")]
    pub allow_recipients: Option<String>,
    /// Comma-separated list of permitted chat JIDs for both reads and writes.
    #[arg(long, env = "WA_ALLOW_CHATS")]
    pub allow_chats: Option<String>,
    /// Colon-separated allowed root directories for outbound `send_file` / `send_audio`.
    #[arg(long, env = "WA_SEND_DIRS")]
    pub send_dirs: Option<String>,
    /// Require two-step draft + `confirm_send` for outbound MCP messages and deletes.
    #[arg(long, env = "WA_CONFIRM_SEND", default_value_t = false)]
    pub confirm_send: bool,
    /// Disable inbound Unicode bidi/control-char scrubbing (enabled by default).
    #[arg(long, env = "WA_NO_SCRUB", default_value_t = false)]
    pub no_scrub: bool,
    /// Anti-ban rate limit for outbound sends per minute (`0` disables limit; default 30).
    #[arg(long, env = "WA_MAX_SENDS_PER_MINUTE", default_value_t = 30)]
    pub max_sends_per_minute: u32,
    /// Optional 24-hour anti-ban ceiling on outbound sends (`0` disables daily limit).
    #[arg(long, env = "WA_MAX_SENDS_PER_DAY", default_value_t = 0)]
    pub max_sends_per_day: u32,
    /// Engage the runtime outbound send kill-switch on startup (`true` pauses all writes).
    #[arg(long, env = "WA_KILL_SWITCH", default_value_t = false)]
    pub kill_switch: bool,
    /// Optional randomized human-pacing jitter before outbound sends in milliseconds (`0` disables).
    #[arg(long, env = "WA_SEND_JITTER_MS", default_value_t = 0)]
    pub send_jitter_ms: u64,
    /// Maximum inbound/outbound media attachment size in MiB (`0` disables cap; default 64).
    #[arg(long, env = "WA_MAX_MEDIA_MB", default_value_t = 64)]
    pub max_media_mb: u64,
    /// Automatic local media retention window in days (`0` keeps downloaded media indefinitely).
    #[arg(long, env = "WA_MEDIA_RETENTION_DAYS", default_value_t = 0)]
    pub media_retention_days: u32,
    /// Automatically reject incoming WhatsApp voice/video calls over pure-Rust VoIP signaling.
    #[arg(long, env = "WA_AUTO_REJECT_CALLS", default_value_t = false)]
    pub auto_reject_calls: bool,
    /// Cooldown window in seconds blocking consecutive duplicate sends to the same chat (`0` disables; default 30).
    #[arg(long, env = "WA_DEDUP_WINDOW_SECS", default_value_t = 30)]
    pub dedup_window_secs: u64,
    /// Advertise online presence on connect instead of stealth `unavailable` presence.
    #[arg(long, env = "WA_ONLINE_PRESENCE", default_value_t = false)]
    pub online_presence: bool,
    /// Automatically trigger session relink when WhatsApp logs out this device.
    #[arg(
        long,
        env = "WA_AUTO_RELINK_ON_LOGOUT",
        default_value_t = false,
        conflicts_with = "no_auto_relink"
    )]
    pub auto_relink_on_logout: bool,
    /// Disable automatic session relink when WhatsApp logs out this device.
    #[arg(
        long,
        env = "WA_NO_AUTO_RELINK",
        default_value_t = false,
        conflicts_with = "auto_relink_on_logout"
    )]
    pub no_auto_relink: bool,
    /// Comma-separated MCP toolsets for `/mcp` (`default`, `lean`, `all`, or subset of `core,messaging,media,admin,groups,contacts,business,automation`).
    #[arg(long, env = "WA_MCP_TOOLSETS", default_value = "default")]
    pub toolsets: String,
    /// Expose Streamable HTTP MCP endpoint on `/mcp` protected by Bearer auth.
    #[arg(long, env = "WA_ENABLE_HTTP_MCP", default_value_t = true)]
    pub enable_http_mcp: bool,
    /// Prompt-injection fencing mode for inbound text (`compat`, `strict`, or `off`).
    #[arg(long, env = "WA_UNTRUSTED_FENCE", default_value = "compat")]
    pub untrusted_fence: String,
    /// Explicitly allow binding outside loopback (requires a strong API token >= 16 chars).
    #[arg(long, env = "WA_ALLOW_REMOTE", default_value_t = false)]
    pub allow_remote: bool,
    /// Comma-separated allowed HTTP Host/Origin entries protecting `/api/*` and `/mcp` against DNS rebinding.
    #[arg(long, env = "MCP_ALLOWED_HOSTS")]
    pub allowed_hosts: Option<String>,
    /// Optional HTTPS URL for signed outbound event webhooks (SSRF-guarded).
    #[arg(long, env = "WA_WEBHOOK_URL")]
    pub webhook_url: Option<String>,
    /// Optional HMAC-SHA256 signing secret for `X-WA-Signature-256` webhook headers.
    #[arg(long, env = "WA_WEBHOOK_SECRET")]
    pub webhook_secret: Option<String>,
    /// Comma-separated webhook event types (`message,connection` or `*`).
    #[arg(long, env = "WA_WEBHOOK_EVENTS")]
    pub webhook_events: Option<String>,
    /// Opt-in: include message text body in `message` webhook payloads (default false).
    #[arg(long, env = "WA_WEBHOOK_INCLUDE_CONTENT", default_value_t = false)]
    pub webhook_include_content: bool,
}

#[derive(Debug, Args)]
pub struct McpCliArgs {
    /// Directory holding `messages.db` and `.api_token`.
    #[arg(long, env = "WA_MCP_STORE_DIR", default_value = "./store")]
    pub store_dir: PathBuf,
    /// Base URL of the running `whatsapp-mcp-rs daemon` HTTP API (auto-discovers `.api_url` when omitted).
    #[arg(long, env = "WA_MCP_API_URL")]
    pub api_url: Option<String>,
    /// Optional bearer token (defaults to reading `store/.api_token` if present).
    #[arg(long, env = "WA_MCP_API_TOKEN")]
    pub api_token: Option<String>,
    /// Reject all mutating MCP write tools cleanly (prompt-injection protection).
    #[arg(long, env = "WA_MCP_READ_ONLY", default_value_t = false)]
    pub read_only: bool,
    /// Comma-separated list of permitted recipient phone numbers or JIDs.
    #[arg(long, env = "WA_ALLOW_RECIPIENTS")]
    pub allow_recipients: Option<String>,
    /// Comma-separated list of permitted chat JIDs for both reads and writes.
    #[arg(long, env = "WA_ALLOW_CHATS")]
    pub allow_chats: Option<String>,
    /// Colon-separated allowed root directories for outbound `send_file` / `send_audio`.
    #[arg(long, env = "WA_SEND_DIRS")]
    pub send_dirs: Option<String>,
    /// Require two-step draft + `confirm_send` for outbound MCP messages and deletes.
    #[arg(long, env = "WA_CONFIRM_SEND", default_value_t = false)]
    pub confirm_send: bool,
    /// Disable inbound Unicode bidi/control-char scrubbing (enabled by default).
    #[arg(long, env = "WA_NO_SCRUB", default_value_t = false)]
    pub no_scrub: bool,
    /// Anti-ban rate limit for outbound sends per minute (`0` disables limit; default 30).
    #[arg(long, env = "WA_MAX_SENDS_PER_MINUTE", default_value_t = 30)]
    pub max_sends_per_minute: u32,
    /// Optional 24-hour anti-ban ceiling on outbound sends (`0` disables daily limit).
    #[arg(long, env = "WA_MAX_SENDS_PER_DAY", default_value_t = 0)]
    pub max_sends_per_day: u32,
    /// Engage the runtime outbound send kill-switch on startup (`true` pauses all writes).
    #[arg(long, env = "WA_KILL_SWITCH", default_value_t = false)]
    pub kill_switch: bool,
    /// Optional randomized human-pacing jitter before outbound sends in milliseconds (`0` disables).
    #[arg(long, env = "WA_SEND_JITTER_MS", default_value_t = 0)]
    pub send_jitter_ms: u64,
    /// Maximum outbound media attachment size in MiB (`0` disables cap; default 64).
    #[arg(long, env = "WA_MAX_MEDIA_MB", default_value_t = 64)]
    pub max_media_mb: u64,
    /// Cooldown window in seconds blocking consecutive duplicate sends to the same chat (`0` disables; default 30).
    #[arg(long, env = "WA_DEDUP_WINDOW_SECS", default_value_t = 30)]
    pub dedup_window_secs: u64,
    /// Comma-separated MCP toolsets (`default`, `lean`, `all`, or subset of `core,messaging,media,admin,groups,contacts,business,automation`).
    #[arg(long, env = "WA_MCP_TOOLSETS", default_value = "default")]
    pub toolsets: String,
    /// Prompt-injection fencing mode for inbound text (`compat`, `strict`, or `off`).
    #[arg(long, env = "WA_UNTRUSTED_FENCE", default_value = "compat")]
    pub untrusted_fence: String,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run the persistent WhatsApp protocol daemon + local HTTP control API (+ optional /mcp).
    Daemon(Box<DaemonCliArgs>),
    /// Run the MCP server over stdio (logs to stderr only).
    Mcp(Box<McpCliArgs>),
    /// Query `/api/health` on the running daemon and print JSON diagnostics.
    Health {
        /// Directory holding `.api_token` and `.api_url`.
        #[arg(long, env = "WA_MCP_STORE_DIR", default_value = "./store")]
        store_dir: PathBuf,
        /// Base URL of the running `whatsapp-mcp-rs daemon` HTTP API (auto-discovers `.api_url` when omitted).
        #[arg(long, env = "WA_MCP_API_URL")]
        api_url: Option<String>,
        /// Optional bearer token (defaults to reading `store/.api_token` if present).
        #[arg(long, env = "WA_MCP_API_TOKEN")]
        api_token: Option<String>,
    },
    /// Print live RAM/CPU/disk consumption and per-tool latency/token usage stats.
    Stats {
        /// Directory holding `messages.db`, `.api_token`, and `.api_url`.
        #[arg(long, env = "WA_MCP_STORE_DIR", default_value = "./store")]
        store_dir: PathBuf,
        /// Base URL of the running `whatsapp-mcp-rs daemon` HTTP API (auto-discovers `.api_url` when omitted).
        #[arg(long, env = "WA_MCP_API_URL")]
        api_url: Option<String>,
        /// Optional bearer token (defaults to reading `store/.api_token` if present).
        #[arg(long, env = "WA_MCP_API_TOKEN")]
        api_token: Option<String>,
        /// Aggregation window in hours (default 24).
        #[arg(long, default_value_t = 24)]
        window_hours: u64,
        /// Output raw JSON instead of a human-readable summary table.
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// Detect installed desktop browsers (Chrome, Chromium, Brave, Edge, Firefox, Safari) on this machine.
    Browsers,
    /// Configure or update a local PBKDF2 secret code for unlocking restricted/locked chats.
    SetLockCode {
        /// Directory holding `messages.db`.
        #[arg(long, env = "WA_MCP_STORE_DIR", default_value = "./store")]
        store_dir: PathBuf,
    },
    /// Temporarily unlock restricted/locked chats on the running daemon via hidden terminal input.
    Unlock {
        /// Directory holding `.api_token` and `.api_url`.
        #[arg(long, env = "WA_MCP_STORE_DIR", default_value = "./store")]
        store_dir: PathBuf,
        /// Base URL of the running `whatsapp-mcp-rs daemon` HTTP API (auto-discovers `.api_url` when omitted).
        #[arg(long, env = "WA_MCP_API_URL")]
        api_url: Option<String>,
        /// Optional bearer token (defaults to reading `store/.api_token` if present).
        #[arg(long, env = "WA_MCP_API_TOKEN")]
        api_token: Option<String>,
        /// Unlock duration in seconds (min 180 = 3 min, default 360 = 6 min, max 86400 = 24 h).
        #[arg(long, default_value_t = DEFAULT_UNLOCK_TTL_SECS)]
        ttl_seconds: u64,
    },
    /// Immediately re-lock restricted/locked chats on the running daemon.
    Lock {
        /// Directory holding `.api_token` and `.api_url`.
        #[arg(long, env = "WA_MCP_STORE_DIR", default_value = "./store")]
        store_dir: PathBuf,
        /// Base URL of the running `whatsapp-mcp-rs daemon` HTTP API (auto-discovers `.api_url` when omitted).
        #[arg(long, env = "WA_MCP_API_URL")]
        api_url: Option<String>,
        /// Optional bearer token (defaults to reading `store/.api_token` if present).
        #[arg(long, env = "WA_MCP_API_TOKEN")]
        api_token: Option<String>,
    },
    /// Run a local security, SQLite, LID-mapping, and connectivity self-check.
    Doctor {
        /// Directory holding `session.db`, `messages.db`, `.api_token`, `.api_url`, and media.
        #[arg(long, env = "WA_MCP_STORE_DIR", default_value = "./store")]
        store_dir: PathBuf,
        /// Base URL of the running `whatsapp-mcp-rs daemon` HTTP API (auto-discovers `.api_url` when omitted).
        #[arg(long, env = "WA_MCP_API_URL")]
        api_url: Option<String>,
        /// Optional bearer token (defaults to reading `store/.api_token` if present).
        #[arg(long, env = "WA_MCP_API_TOKEN")]
        api_token: Option<String>,
    },
    /// Portable SHA-256 / HMAC-SHA256 / AES-256-GCM vault export and idempotent merge utilities.
    Vault {
        #[command(subcommand)]
        action: VaultCommand,
    },
    /// Check an individual contact's online presence or last seen timestamp.
    Presence {
        /// Target phone number, PN JID (`...@s.whatsapp.net`), or LID (`...@lid`).
        target: String,
        /// Active probe wait timeout in seconds (`1..=5`, default `3`).
        #[arg(long, default_value_t = 3)]
        wait_seconds: u32,
        /// Directory holding `.api_token` and `.api_url`.
        #[arg(long, env = "WA_MCP_STORE_DIR", default_value = "./store")]
        store_dir: PathBuf,
        /// Base URL of the running `whatsapp-mcp-rs daemon` HTTP API (auto-discovers `.api_url` when omitted).
        #[arg(long, env = "WA_MCP_API_URL")]
        api_url: Option<String>,
        /// Optional bearer token (defaults to reading `store/.api_token` if present).
        #[arg(long, env = "WA_MCP_API_TOKEN")]
        api_token: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum VaultCommand {
    /// Export chats, messages, contacts, and LID mappings into an integrity-checked `.wmv` bundle.
    Export {
        /// Directory holding `messages.db`.
        #[arg(long, env = "WA_MCP_STORE_DIR", default_value = "./store")]
        store_dir: PathBuf,
        /// Output file path for the portable vault bundle (written with `0600` permissions).
        #[arg(long)]
        output: PathBuf,
        /// Optional passphrase for HMAC-SHA256 tamper authentication or AES-256-GCM encryption (prefer env `WA_VAULT_PASSPHRASE`).
        #[arg(long, env = "WA_VAULT_PASSPHRASE")]
        passphrase: Option<String>,
        /// Encrypt the vault payload at rest using PBKDF2-HMAC-SHA256 (600,000 rounds) + AES-256-GCM (requires passphrase).
        #[arg(long, env = "WA_VAULT_ENCRYPT", default_value_t = false)]
        encrypt: bool,
    },
    /// Verify and idempotently merge a `.wmv` vault bundle into the local `messages.db`.
    Merge {
        /// Directory holding `messages.db`.
        #[arg(long, env = "WA_MCP_STORE_DIR", default_value = "./store")]
        store_dir: PathBuf,
        /// Input path to a `.wmv` vault bundle produced by `vault export`.
        #[arg(long)]
        input: PathBuf,
        /// Optional passphrase matching an AES-256-GCM encrypted (v2) or HMAC-SHA256 authenticated (v1) bundle (prefer env `WA_VAULT_PASSPHRASE`).
        #[arg(long, env = "WA_VAULT_PASSPHRASE")]
        passphrase: Option<String>,
    },
}

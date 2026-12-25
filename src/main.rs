use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context;
use clap::{Args, Parser, Subcommand};
use rmcp::{ServiceExt, transport::stdio};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

use whatsapp_mcp_rs::adapters::http_gateway::HttpWhatsAppGateway;
use whatsapp_mcp_rs::adapters::whatsapp_native::NativeWhatsAppAdapter;
use whatsapp_mcp_rs::config::{
    AppConfig, DEFAULT_API_BIND, DEFAULT_API_URL, QrMode, ToolsetsFilter,
};
use whatsapp_mcp_rs::daemon::http_api::build_router_full_with_chat_lock;
use whatsapp_mcp_rs::daemon::scheduler::spawn_scheduled_outbox_worker;
use whatsapp_mcp_rs::domain::browser::{BrowserChoice, DEFAULT_BROWSER, detect_installed_browsers};
use whatsapp_mcp_rs::domain::chat_lock::{
    CHAT_LOCK_META_KEY, DEFAULT_UNLOCK_TTL_SECS, StoredSecretCode,
};
use whatsapp_mcp_rs::domain::pairing::PairingHub;
use whatsapp_mcp_rs::domain::protocol::{detect_system_hostname, resolve_device_name};
use whatsapp_mcp_rs::domain::security::{
    AllowedHostsPolicy, SecurityPolicy, UntrustedFenceMode, api_token_path, api_url_path,
    load_existing_api_token, load_or_create_api_token, read_active_api_url,
    remove_active_api_url_if_matches, resolve_api_url, validate_bind_security,
    write_active_api_url,
};
use whatsapp_mcp_rs::domain::telemetry::{AuditLogger, UsageSummary};
use whatsapp_mcp_rs::domain::vault::{export_vault_with_options, merge_vault};
use whatsapp_mcp_rs::domain::webhooks::{WebhookConfig, WebhookDispatcher};
use whatsapp_mcp_rs::mcp::server::WhatsAppMcpServer;
use whatsapp_mcp_rs::ports::gateway::WhatsAppGateway;
use whatsapp_mcp_rs::storage::sqlite::SqliteMessageStore;

#[derive(Debug, Parser)]
#[command(
    name = "whatsapp-mcp-rs",
    version,
    about = "High-performance native Rust WhatsApp daemon and MCP server"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Args)]
struct DaemonCliArgs {
    /// Directory holding `session.db`, `messages.db`, `.api_token`, and downloaded media.
    #[arg(long, env = "WA_MCP_STORE_DIR", default_value = "./store")]
    store_dir: PathBuf,
    /// Socket bind address for the local control HTTP API.
    #[arg(long, env = "WA_MCP_API_BIND", default_value = DEFAULT_API_BIND)]
    api_bind: String,
    /// Fail instead of falling back to an ephemeral free port if `api_bind` is occupied.
    #[arg(long, env = "WA_MCP_STRICT_PORT", default_value_t = false)]
    strict_port: bool,
    /// Optional bearer token protecting `/api/*` and `/mcp` (defaults to `store/.api_token`).
    #[arg(long, env = "WA_MCP_API_TOKEN")]
    api_token: Option<String>,
    /// Optional secondary bearer token granting hard read-only access to `/api/*` and `/mcp`.
    #[arg(long, env = "WA_MCP_READ_ONLY_API_TOKEN")]
    read_only_api_token: Option<String>,
    /// Optional WhatsApp Web version override (`MAJOR.MINOR.PATCH`).
    #[arg(long, env = "WA_VERSION")]
    wa_version: Option<String>,
    /// Optional phone number (digits with country code) to pair via code instead of QR.
    #[arg(long, env = "WA_PAIR_PHONE")]
    pair_phone: Option<String>,
    /// Device name shown in WhatsApp -> Linked Devices (defaults to `whatsapp-mcp-rs (<OS>) [<4-char-host>]`).
    #[arg(long, env = "WA_DEVICE_NAME")]
    device_name: Option<String>,
    /// Optional device tag appended as `[tag]` (defaults to first 4 chars of hostname; set `none` or `""` to omit).
    #[arg(long, env = "WA_DEVICE_TAG")]
    device_tag: Option<String>,
    /// Linked Device icon/platform (desktop, chrome, firefox, safari, edge, opera, catalina).
    #[arg(long, env = "WA_DEVICE_PLATFORM", default_value = "desktop")]
    device_platform: String,
    /// How pairing QR codes are displayed (`web`, `terminal`, or `none`).
    #[arg(long, env = "WA_QR_MODE", default_value = "web")]
    qr_mode: String,
    /// Browser used to open local pairing and secure-unlock windows (`auto`, `chrome`, `chromium`, `brave`, `edge`, `firefox`, `safari`, `system`).
    #[arg(long, env = "WA_BROWSER", default_value = DEFAULT_BROWSER)]
    browser: String,
    /// Optional explicit path to a browser binary (Chrome/Chromium/Brave/Edge/Firefox).
    #[arg(long, alias = "chrome-bin", env = "WA_BROWSER_BIN")]
    browser_bin: Option<PathBuf>,
    /// Reject all mutating `/api/*` and `/mcp` write actions cleanly.
    #[arg(long, env = "WA_MCP_READ_ONLY", default_value_t = false)]
    read_only: bool,
    /// Comma-separated list of permitted recipient phone numbers or JIDs.
    #[arg(long, env = "WA_ALLOW_RECIPIENTS")]
    allow_recipients: Option<String>,
    /// Comma-separated list of permitted chat JIDs for both reads and writes.
    #[arg(long, env = "WA_ALLOW_CHATS")]
    allow_chats: Option<String>,
    /// Colon-separated allowed root directories for outbound `send_file` / `send_audio`.
    #[arg(long, env = "WA_SEND_DIRS")]
    send_dirs: Option<String>,
    /// Require two-step draft + `confirm_send` for outbound MCP messages and deletes.
    #[arg(long, env = "WA_CONFIRM_SEND", default_value_t = false)]
    confirm_send: bool,
    /// Disable inbound Unicode bidi/control-char scrubbing (enabled by default).
    #[arg(long, env = "WA_NO_SCRUB", default_value_t = false)]
    no_scrub: bool,
    /// Anti-ban rate limit for outbound sends per minute (`0` disables limit; default 30).
    #[arg(long, env = "WA_MAX_SENDS_PER_MINUTE", default_value_t = 30)]
    max_sends_per_minute: u32,
    /// Optional 24-hour anti-ban ceiling on outbound sends (`0` disables daily limit).
    #[arg(long, env = "WA_MAX_SENDS_PER_DAY", default_value_t = 0)]
    max_sends_per_day: u32,
    /// Engage the runtime outbound send kill-switch on startup (`true` pauses all writes).
    #[arg(long, env = "WA_KILL_SWITCH", default_value_t = false)]
    kill_switch: bool,
    /// Optional randomized human-pacing jitter before outbound sends in milliseconds (`0` disables).
    #[arg(long, env = "WA_SEND_JITTER_MS", default_value_t = 0)]
    send_jitter_ms: u64,
    /// Maximum inbound/outbound media attachment size in MiB (`0` disables cap; default 64).
    #[arg(long, env = "WA_MAX_MEDIA_MB", default_value_t = 64)]
    max_media_mb: u64,
    /// Automatic local media retention window in days (`0` keeps downloaded media indefinitely).
    #[arg(long, env = "WA_MEDIA_RETENTION_DAYS", default_value_t = 0)]
    media_retention_days: u32,
    /// Automatically reject incoming WhatsApp voice/video calls over pure-Rust VoIP signaling.
    #[arg(long, env = "WA_AUTO_REJECT_CALLS", default_value_t = false)]
    auto_reject_calls: bool,
    /// Cooldown window in seconds blocking consecutive duplicate sends to the same chat (`0` disables; default 30).
    #[arg(long, env = "WA_DEDUP_WINDOW_SECS", default_value_t = 30)]
    dedup_window_secs: u64,
    /// Advertise online presence on connect instead of stealth `unavailable` presence.
    #[arg(long, env = "WA_ONLINE_PRESENCE", default_value_t = false)]
    online_presence: bool,
    /// Comma-separated MCP toolsets for `/mcp` (`default`, `lean`, `all`, or subset of `core,messaging,media,admin,groups,contacts,business,automation`).
    #[arg(long, env = "WA_MCP_TOOLSETS", default_value = "default")]
    toolsets: String,
    /// Expose Streamable HTTP MCP endpoint on `/mcp` protected by Bearer auth.
    #[arg(long, env = "WA_ENABLE_HTTP_MCP", default_value_t = true)]
    enable_http_mcp: bool,
    /// Prompt-injection fencing mode for inbound text (`compat`, `strict`, or `off`).
    #[arg(long, env = "WA_UNTRUSTED_FENCE", default_value = "compat")]
    untrusted_fence: String,
    /// Explicitly allow binding outside loopback (requires a strong API token >= 16 chars).
    #[arg(long, env = "WA_ALLOW_REMOTE", default_value_t = false)]
    allow_remote: bool,
    /// Comma-separated allowed HTTP Host/Origin entries protecting `/api/*` and `/mcp` against DNS rebinding.
    #[arg(long, env = "MCP_ALLOWED_HOSTS")]
    allowed_hosts: Option<String>,
    /// Optional HTTPS URL for signed outbound event webhooks (SSRF-guarded).
    #[arg(long, env = "WA_WEBHOOK_URL")]
    webhook_url: Option<String>,
    /// Optional HMAC-SHA256 signing secret for `X-WA-Signature-256` webhook headers.
    #[arg(long, env = "WA_WEBHOOK_SECRET")]
    webhook_secret: Option<String>,
    /// Comma-separated webhook event types (`message,connection` or `*`).
    #[arg(long, env = "WA_WEBHOOK_EVENTS")]
    webhook_events: Option<String>,
    /// Opt-in: include message text body in `message` webhook payloads (default false).
    #[arg(long, env = "WA_WEBHOOK_INCLUDE_CONTENT", default_value_t = false)]
    webhook_include_content: bool,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the persistent WhatsApp protocol daemon + local HTTP control API (+ optional /mcp).
    Daemon(Box<DaemonCliArgs>),
    /// Run the MCP server over stdio (logs to stderr only).
    Mcp {
        /// Directory holding `messages.db` and `.api_token`.
        #[arg(long, env = "WA_MCP_STORE_DIR", default_value = "./store")]
        store_dir: PathBuf,
        /// Base URL of the running `whatsapp-mcp-rs daemon` HTTP API (auto-discovers `.api_url` when omitted).
        #[arg(long, env = "WA_MCP_API_URL")]
        api_url: Option<String>,
        /// Optional bearer token (defaults to reading `store/.api_token` if present).
        #[arg(long, env = "WA_MCP_API_TOKEN")]
        api_token: Option<String>,
        /// Reject all mutating MCP write tools cleanly (prompt-injection protection).
        #[arg(long, env = "WA_MCP_READ_ONLY", default_value_t = false)]
        read_only: bool,
        /// Comma-separated list of permitted recipient phone numbers or JIDs.
        #[arg(long, env = "WA_ALLOW_RECIPIENTS")]
        allow_recipients: Option<String>,
        /// Comma-separated list of permitted chat JIDs for both reads and writes.
        #[arg(long, env = "WA_ALLOW_CHATS")]
        allow_chats: Option<String>,
        /// Colon-separated allowed root directories for outbound `send_file` / `send_audio`.
        #[arg(long, env = "WA_SEND_DIRS")]
        send_dirs: Option<String>,
        /// Require two-step draft + `confirm_send` for outbound MCP messages and deletes.
        #[arg(long, env = "WA_CONFIRM_SEND", default_value_t = false)]
        confirm_send: bool,
        /// Disable inbound Unicode bidi/control-char scrubbing (enabled by default).
        #[arg(long, env = "WA_NO_SCRUB", default_value_t = false)]
        no_scrub: bool,
        /// Anti-ban rate limit for outbound sends per minute (`0` disables limit; default 30).
        #[arg(long, env = "WA_MAX_SENDS_PER_MINUTE", default_value_t = 30)]
        max_sends_per_minute: u32,
        /// Optional 24-hour anti-ban ceiling on outbound sends (`0` disables daily limit).
        #[arg(long, env = "WA_MAX_SENDS_PER_DAY", default_value_t = 0)]
        max_sends_per_day: u32,
        /// Engage the runtime outbound send kill-switch on startup (`true` pauses all writes).
        #[arg(long, env = "WA_KILL_SWITCH", default_value_t = false)]
        kill_switch: bool,
        /// Optional randomized human-pacing jitter before outbound sends in milliseconds (`0` disables).
        #[arg(long, env = "WA_SEND_JITTER_MS", default_value_t = 0)]
        send_jitter_ms: u64,
        /// Maximum outbound media attachment size in MiB (`0` disables cap; default 64).
        #[arg(long, env = "WA_MAX_MEDIA_MB", default_value_t = 64)]
        max_media_mb: u64,
        /// Cooldown window in seconds blocking consecutive duplicate sends to the same chat (`0` disables; default 30).
        #[arg(long, env = "WA_DEDUP_WINDOW_SECS", default_value_t = 30)]
        dedup_window_secs: u64,
        /// Comma-separated MCP toolsets (`default`, `lean`, `all`, or subset of `core,messaging,media,admin,groups,contacts,business,automation`).
        #[arg(long, env = "WA_MCP_TOOLSETS", default_value = "default")]
        toolsets: String,
        /// Prompt-injection fencing mode for inbound text (`compat`, `strict`, or `off`).
        #[arg(long, env = "WA_UNTRUSTED_FENCE", default_value = "compat")]
        untrusted_fence: String,
    },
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
}

#[derive(Debug, Subcommand)]
enum VaultCommand {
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

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    init_tracing();
    let cli = Cli::parse();

    match cli.command {
        Command::Daemon(args) => {
            let DaemonCliArgs {
                store_dir,
                api_bind,
                strict_port,
                api_token,
                read_only_api_token,
                wa_version,
                pair_phone,
                device_name,
                device_tag,
                device_platform,
                qr_mode,
                browser,
                browser_bin,
                read_only,
                allow_recipients,
                allow_chats,
                send_dirs,
                confirm_send,
                no_scrub,
                max_sends_per_minute,
                max_sends_per_day,
                kill_switch,
                send_jitter_ms,
                max_media_mb,
                media_retention_days,
                auto_reject_calls,
                dedup_window_secs,
                online_presence,
                toolsets,
                enable_http_mcp,
                untrusted_fence,
                allow_remote,
                allowed_hosts,
                webhook_url,
                webhook_secret,
                webhook_events,
                webhook_include_content,
            } = *args;
            let read_only_api_token = resolve_read_only_api_token(
                read_only_api_token,
                std::env::var("WA_MCP_READ_ONLY_TOKEN").ok(),
            );
            run_daemon(DaemonOptions {
                store_dir,
                api_bind,
                strict_port,
                api_token,
                read_only_api_token,
                wa_version,
                pair_phone,
                device_name,
                device_tag,
                device_platform,
                qr_mode,
                browser,
                browser_bin,
                read_only,
                allow_recipients,
                allow_chats,
                send_dirs,
                confirm_send,
                scrub_inbound: !no_scrub,
                untrusted_fence,
                allow_remote,
                allowed_hosts,
                webhook_url,
                webhook_secret,
                webhook_events,
                webhook_include_content,
                max_sends_per_minute: (max_sends_per_minute > 0).then_some(max_sends_per_minute),
                max_sends_per_day: (max_sends_per_day > 0).then_some(max_sends_per_day),
                kill_switch,
                send_jitter_ms: (send_jitter_ms > 0).then_some(send_jitter_ms),
                max_media_mb: (max_media_mb > 0).then_some(max_media_mb),
                media_retention_days,
                auto_reject_calls,
                dedup_window_secs: (dedup_window_secs > 0).then_some(dedup_window_secs),
                stealth_presence: !online_presence,
                toolsets,
                enable_http_mcp,
            })
            .await
        }
        Command::Mcp {
            store_dir,
            api_url,
            api_token,
            read_only,
            allow_recipients,
            allow_chats,
            send_dirs,
            confirm_send,
            no_scrub,
            max_sends_per_minute,
            max_sends_per_day,
            kill_switch,
            send_jitter_ms,
            max_media_mb,
            dedup_window_secs,
            toolsets,
            untrusted_fence,
        } => {
            run_mcp(McpOptions {
                store_dir,
                api_url,
                api_token,
                read_only,
                allow_recipients,
                allow_chats,
                send_dirs,
                confirm_send,
                scrub_inbound: !no_scrub,
                untrusted_fence,
                max_sends_per_minute: (max_sends_per_minute > 0).then_some(max_sends_per_minute),
                max_sends_per_day: (max_sends_per_day > 0).then_some(max_sends_per_day),
                kill_switch,
                send_jitter_ms: (send_jitter_ms > 0).then_some(send_jitter_ms),
                max_media_mb: (max_media_mb > 0).then_some(max_media_mb),
                dedup_window_secs: (dedup_window_secs > 0).then_some(dedup_window_secs),
                toolsets,
            })
            .await
        }
        Command::Health {
            store_dir,
            api_url,
            api_token,
        } => run_health(store_dir, api_url, api_token).await,
        Command::Stats {
            store_dir,
            api_url,
            api_token,
            window_hours,
            json,
        } => run_stats(store_dir, api_url, api_token, window_hours, json).await,
        Command::Browsers => {
            run_browsers();
            Ok(())
        }
        Command::SetLockCode { store_dir } => run_set_lock_code(store_dir),
        Command::Unlock {
            store_dir,
            api_url,
            api_token,
            ttl_seconds,
        } => run_unlock(store_dir, api_url, api_token, ttl_seconds).await,
        Command::Lock {
            store_dir,
            api_url,
            api_token,
        } => run_lock(store_dir, api_url, api_token).await,
        Command::Doctor {
            store_dir,
            api_url,
            api_token,
        } => run_doctor(store_dir, api_url, api_token).await,
        Command::Vault { action } => run_vault(action),
    }
}

struct DaemonOptions {
    store_dir: PathBuf,
    api_bind: String,
    strict_port: bool,
    api_token: Option<String>,
    read_only_api_token: Option<String>,
    wa_version: Option<String>,
    pair_phone: Option<String>,
    device_name: Option<String>,
    device_tag: Option<String>,
    device_platform: String,
    qr_mode: String,
    browser: String,
    browser_bin: Option<PathBuf>,
    read_only: bool,
    allow_recipients: Option<String>,
    allow_chats: Option<String>,
    send_dirs: Option<String>,
    confirm_send: bool,
    scrub_inbound: bool,
    untrusted_fence: String,
    allow_remote: bool,
    allowed_hosts: Option<String>,
    webhook_url: Option<String>,
    webhook_secret: Option<String>,
    webhook_events: Option<String>,
    webhook_include_content: bool,
    max_sends_per_minute: Option<u32>,
    max_sends_per_day: Option<u32>,
    kill_switch: bool,
    send_jitter_ms: Option<u64>,
    max_media_mb: Option<u64>,
    media_retention_days: u32,
    auto_reject_calls: bool,
    dedup_window_secs: Option<u64>,
    stealth_presence: bool,
    toolsets: String,
    enable_http_mcp: bool,
}

struct McpOptions {
    store_dir: PathBuf,
    api_url: Option<String>,
    api_token: Option<String>,
    read_only: bool,
    allow_recipients: Option<String>,
    allow_chats: Option<String>,
    send_dirs: Option<String>,
    confirm_send: bool,
    scrub_inbound: bool,
    untrusted_fence: String,
    max_sends_per_minute: Option<u32>,
    max_sends_per_day: Option<u32>,
    kill_switch: bool,
    send_jitter_ms: Option<u64>,
    max_media_mb: Option<u64>,
    dedup_window_secs: Option<u64>,
    toolsets: String,
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("whatsapp_mcp_rs=info,whatsapp_rust::retry=info,warn"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();
}

#[allow(clippy::too_many_arguments)]
fn build_security_policy(
    read_only: bool,
    allow_recipients: Option<&str>,
    allow_chats: Option<&str>,
    send_dirs: Option<&str>,
    store_dir: &Path,
    confirm_send: bool,
    scrub_inbound: bool,
    untrusted_fence: &str,
    allowed_hosts: AllowedHostsPolicy,
    max_sends_per_minute: Option<u32>,
    max_sends_per_day: Option<u32>,
    kill_switch: bool,
    send_jitter_ms: Option<u64>,
    max_media_mb: Option<u64>,
    read_only_api_token: Option<&str>,
    dedup_window_secs: Option<u64>,
) -> anyhow::Result<SecurityPolicy> {
    let fence_mode = if !scrub_inbound {
        UntrustedFenceMode::Off
    } else {
        UntrustedFenceMode::parse(untrusted_fence).context("invalid --untrusted-fence")?
    };
    let policy = SecurityPolicy::new(read_only, allow_recipients)
        .context("invalid --allow-recipients")?
        .with_allowed_chats(allow_chats)
        .context("invalid --allow-chats")?
        .with_store_dir(Some(store_dir))
        .with_send_dirs(send_dirs)
        .context("invalid --send-dirs")?
        .with_confirm_send(confirm_send)
        .with_fence_mode(fence_mode)
        .with_allowed_hosts(allowed_hosts)
        .with_max_sends_per_minute(max_sends_per_minute)
        .with_max_sends_per_day(max_sends_per_day)
        .with_send_jitter_ms(send_jitter_ms)
        .with_kill_switch(kill_switch)
        .with_max_media_mb(max_media_mb)
        .with_read_only_api_token(read_only_api_token)
        .with_dedup_window_secs(dedup_window_secs);
    Ok(policy)
}

async fn bind_with_fallback(requested: &str, strict_port: bool) -> anyhow::Result<TcpListener> {
    match TcpListener::bind(requested).await {
        Ok(listener) => Ok(listener),
        Err(err) if err.kind() == std::io::ErrorKind::AddrInUse && !strict_port => {
            let host = requested
                .rsplit_once(':')
                .map(|(h, _)| h)
                .filter(|h| !h.is_empty())
                .unwrap_or("127.0.0.1");
            let fallback_bind = format!("{host}:0");
            let listener = TcpListener::bind(&fallback_bind).await.with_context(|| {
                format!("port '{requested}' in use and fallback bind '{fallback_bind}' failed")
            })?;
            let actual = listener.local_addr()?;
            warn!(
                requested,
                fallback = %actual,
                "requested port already in use; bound free ephemeral port"
            );
            Ok(listener)
        }
        Err(err) => {
            Err(err).with_context(|| format!("failed binding HTTP control API to {requested}"))
        }
    }
}

async fn run_daemon(opts: DaemonOptions) -> anyhow::Result<()> {
    let qr_mode = QrMode::parse(&opts.qr_mode).context("invalid --qr-mode")?;
    let browser = BrowserChoice::parse(&opts.browser).context("invalid --browser")?;
    if let Some(ref bin) = opts.browser_bin
        && !bin.is_file()
    {
        anyhow::bail!(
            "invalid --browser-bin: binary not found at '{}'",
            bin.display()
        );
    }
    let toolsets = ToolsetsFilter::parse(&opts.toolsets).context("invalid --toolsets")?;
    let token = load_or_create_api_token(&opts.store_dir, opts.api_token.as_deref())
        .context("failed provisioning daemon API token")?;
    validate_bind_security(&opts.api_bind, Some(&token), opts.allow_remote)
        .context("bind security check failed")?;
    let allowed_hosts =
        AllowedHostsPolicy::from_csv_and_bind(opts.allowed_hosts.as_deref(), Some(&opts.api_bind));
    let security = build_security_policy(
        opts.read_only,
        opts.allow_recipients.as_deref(),
        opts.allow_chats.as_deref(),
        opts.send_dirs.as_deref(),
        &opts.store_dir,
        opts.confirm_send,
        opts.scrub_inbound,
        &opts.untrusted_fence,
        allowed_hosts,
        opts.max_sends_per_minute,
        opts.max_sends_per_day,
        opts.kill_switch,
        opts.send_jitter_ms,
        opts.max_media_mb,
        opts.read_only_api_token.as_deref(),
        opts.dedup_window_secs,
    )?;

    let listener = bind_with_fallback(&opts.api_bind, opts.strict_port).await?;
    let bound_addr = listener.local_addr()?.to_string();

    let resolved_device_name = resolve_device_name(
        opts.device_name.as_deref(),
        opts.device_tag.as_deref(),
        detect_system_hostname().as_deref(),
    );

    let mut config = AppConfig {
        store_dir: opts.store_dir.clone(),
        api_bind: bound_addr.clone(),
        api_url: format!("http://{bound_addr}"),
        strict_port: opts.strict_port,
        api_token: Some(token.clone()),
        read_only_api_token: opts.read_only_api_token.clone(),
        wa_version: opts.wa_version,
        pair_phone: opts.pair_phone,
        device_name: resolved_device_name,
        device_platform: opts.device_platform,
        qr_mode,
        browser,
        browser_bin: opts.browser_bin,
        read_only: opts.read_only,
        allow_recipients: opts.allow_recipients,
        allow_chats: opts.allow_chats,
        send_dirs: opts.send_dirs,
        confirm_send: opts.confirm_send,
        scrub_inbound: security.scrub_inbound,
        max_sends_per_minute: opts.max_sends_per_minute,
        max_sends_per_day: opts.max_sends_per_day,
        kill_switch: opts.kill_switch,
        send_jitter_ms: opts.send_jitter_ms,
        max_media_mb: opts.max_media_mb,
        media_retention_days: opts.media_retention_days,
        auto_reject_calls: opts.auto_reject_calls,
        dedup_window_secs: opts.dedup_window_secs,
        stealth_presence: opts.stealth_presence,
        toolsets: opts.toolsets,
        enable_http_mcp: opts.enable_http_mcp,
    };
    let actual_url = config.local_browser_base_url();
    config.api_url = actual_url.clone();
    if let Err(err) = write_active_api_url(&opts.store_dir, &actual_url) {
        warn!("failed writing .api_url discovery file: {err}");
    }

    let store = SqliteMessageStore::open(&config.messages_db_path())
        .context("failed opening SQLite message store")?;
    let audit = match AuditLogger::new(&opts.store_dir) {
        Ok(logger) => {
            if let Ok(pruned) = logger.prune_old_entries(30, false)
                && pruned > 0
            {
                info!(pruned, "pruned old audit log entries");
            }
            Some(Arc::new(logger))
        }
        Err(err) => {
            warn!("failed initializing audit logger: {err}");
            None
        }
    };

    let pairing = Arc::new(PairingHub::new());
    let adapter = Arc::new(
        NativeWhatsAppAdapter::new(config.clone(), store.clone(), pairing.clone())
            .context("failed initializing native WhatsApp adapter")?,
    );
    if let Some(ref wh_url) = opts.webhook_url {
        let wh_cfg = WebhookConfig::new(
            wh_url.clone(),
            opts.webhook_secret.clone(),
            opts.webhook_events.as_deref(),
            opts.webhook_include_content,
        )
        .context("invalid webhook configuration")?;
        let dispatcher =
            WebhookDispatcher::spawn(wh_cfg).context("failed starting webhook dispatcher")?;
        adapter.attach_webhook_dispatcher(dispatcher);
        info!(webhook_url = %wh_url, include_content = opts.webhook_include_content, "signed outbound webhook dispatcher enabled");
    }

    let scheduler_store = store.clone();
    let scheduler_security = security.clone();
    let router = build_router_full_with_chat_lock(
        adapter.clone(),
        pairing,
        adapter.chat_lock(),
        Some(token),
        security,
        Some(store),
        audit,
        toolsets,
        opts.store_dir.clone(),
        opts.enable_http_mcp,
    );
    info!(
        bind = %bound_addr,
        api_url = %actual_url,
        device_name = %config.device_name,
        read_only = opts.read_only,
        http_mcp = opts.enable_http_mcp,
        "HTTP control API listening (bearer auth enabled)"
    );

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    adapter.attach_shutdown_tx(shutdown_tx.clone());

    let scheduler_handle = spawn_scheduled_outbox_worker(
        scheduler_store,
        adapter.clone(),
        scheduler_security,
        adapter.chat_lock(),
        std::time::Duration::from_secs(2),
        shutdown_tx.subscribe(),
    );

    let disable_update_check = std::env::var("WA_NO_UPDATE_CHECK")
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
        .unwrap_or(false);
    if !disable_update_check {
        adapter.updater().spawn_background_watcher(
            std::time::Duration::from_secs(6 * 3600),
            shutdown_tx.subscribe(),
        );
    }

    let supervisor_adapter = adapter.clone();
    let supervisor_handle = tokio::spawn(async move {
        if let Err(err) = supervisor_adapter.run_supervisor(shutdown_rx).await {
            error!("whatsapp supervisor exited with error: {err}");
        }
    });

    let mut http_shutdown_rx = shutdown_tx.subscribe();
    let server = axum::serve(listener, router).with_graceful_shutdown(async move {
        while !*http_shutdown_rx.borrow() {
            if http_shutdown_rx.changed().await.is_err() {
                break;
            }
        }
    });

    let ctrl_c_tx = shutdown_tx.clone();
    tokio::spawn(async move {
        wait_for_shutdown_signal().await;
        info!("shutdown signal received, stopping daemon...");
        let _ = ctrl_c_tx.send(true);
    });

    let serve_result = server.await;
    let _ = shutdown_tx.send(true);
    let _ = scheduler_handle.await;
    let _ = supervisor_handle.await;
    remove_active_api_url_if_matches(&opts.store_dir, &actual_url);

    serve_result.context("HTTP control server failed")?;
    Ok(())
}

async fn run_mcp(opts: McpOptions) -> anyhow::Result<()> {
    let toolsets = ToolsetsFilter::parse(&opts.toolsets).context("invalid --toolsets")?;
    let token = load_existing_api_token(&opts.store_dir, opts.api_token.as_deref())
        .context("failed reading API token")?;
    let resolved_url = resolve_api_url(&opts.store_dir, opts.api_url.as_deref(), DEFAULT_API_URL);
    let security = build_security_policy(
        opts.read_only,
        opts.allow_recipients.as_deref(),
        opts.allow_chats.as_deref(),
        opts.send_dirs.as_deref(),
        &opts.store_dir,
        opts.confirm_send,
        opts.scrub_inbound,
        &opts.untrusted_fence,
        AllowedHostsPolicy::default(),
        opts.max_sends_per_minute,
        opts.max_sends_per_day,
        opts.kill_switch,
        opts.send_jitter_ms,
        opts.max_media_mb,
        None,
        opts.dedup_window_secs,
    )?;

    let config = AppConfig {
        store_dir: opts.store_dir.clone(),
        api_url: resolved_url.clone(),
        ..Default::default()
    };

    let store = SqliteMessageStore::open(&config.messages_db_path())
        .context("failed opening SQLite message store")?;
    if let Ok(stats) = store.stats()
        && stats.lid_mappings == 0
        && config.session_db_path().exists()
        && let Ok(synced) = store.sync_lid_mappings_from_session_db(&config.session_db_path())
        && synced > 0
    {
        info!(synced, "synced LID mappings from session.db on MCP startup");
    }

    let audit = AuditLogger::new(&opts.store_dir).ok().map(Arc::new);
    let allow_url_reload = opts
        .api_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_none();
    let allow_token_reload = opts
        .api_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_none();
    let gateway: Arc<dyn WhatsAppGateway> = Arc::new(
        HttpWhatsAppGateway::new(resolved_url.clone(), token)
            .with_store_discovery(opts.store_dir.clone(), allow_url_reload, allow_token_reload)
            .with_caller_audit(audit.is_some()),
    );
    let server = WhatsAppMcpServer::new_with_options(
        store,
        gateway,
        security,
        toolsets,
        audit,
        "mcp-stdio".to_string(),
        opts.store_dir,
    );

    info!(
        api_url = %resolved_url,
        read_only = opts.read_only,
        confirm_send = opts.confirm_send,
        tools = server.active_tools().len(),
        "starting WhatsApp MCP server on stdio"
    );
    let running = server.serve(stdio()).await?;
    running.waiting().await?;
    Ok(())
}

async fn run_health(
    store_dir: PathBuf,
    api_url: Option<String>,
    api_token: Option<String>,
) -> anyhow::Result<()> {
    let token = load_existing_api_token(&store_dir, api_token.as_deref())
        .context("failed reading API token")?;
    let resolved_url = resolve_api_url(&store_dir, api_url.as_deref(), DEFAULT_API_URL);
    let gateway = HttpWhatsAppGateway::new(resolved_url, token);
    let health = gateway.health().await?;
    println!("{}", serde_json::to_string_pretty(&health)?);
    Ok(())
}

async fn run_stats(
    store_dir: PathBuf,
    api_url: Option<String>,
    api_token: Option<String>,
    window_hours: u64,
    as_json: bool,
) -> anyhow::Result<()> {
    let token = load_existing_api_token(&store_dir, api_token.as_deref())
        .context("failed reading API token")?;
    let resolved_url = resolve_api_url(&store_dir, api_url.as_deref(), DEFAULT_API_URL);
    let gateway = HttpWhatsAppGateway::new(resolved_url, token);

    let summary: UsageSummary = match gateway.usage_stats(window_hours).await {
        Ok(live) => live,
        Err(err) => {
            let db_path = store_dir.join("messages.db");
            if !db_path.exists() {
                return Err(err.into());
            }
            let store = SqliteMessageStore::open(&db_path)?;
            store.usage_stats(window_hours, &store_dir)?
        }
    };

    if as_json {
        println!("{}", serde_json::to_string_pretty(&summary)?);
        return Ok(());
    }

    print_stats_table(&summary);
    Ok(())
}

fn print_stats_table(s: &UsageSummary) {
    println!(
        "=== whatsapp-mcp-rs v{} — Consumo y Uso ({}h) ===",
        env!("CARGO_PKG_VERSION"),
        s.window_hours
    );
    println!(
        "Proceso PID {:?} | Threads: {:?} | CPU acumulada: {:?} ms",
        s.resources.pid, s.resources.threads, s.resources.cpu_time_ms
    );
    println!(
        "RAM privada real (Private_Dirty): {} KB | PSS: {} KB | RSS: {} KB | Swap: {} KB",
        s.resources.private_dirty_kb.unwrap_or(0),
        s.resources.pss_kb.unwrap_or(0),
        s.resources.rss_kb.unwrap_or(0),
        s.resources.swap_kb.unwrap_or(0),
    );
    println!(
        "Disco store: messages.db={:.2} MB, WAL={:.2} MB, session.db={:.2} MB, audit={:.1} KB, media={:.2} MB",
        s.resources.messages_db_bytes as f64 / 1_048_576.0,
        s.resources.messages_wal_bytes as f64 / 1_048_576.0,
        s.resources.session_db_bytes as f64 / 1_048_576.0,
        s.resources.audit_log_bytes as f64 / 1024.0,
        s.resources.media_dir_bytes as f64 / 1_048_576.0,
    );
    println!(
        "Indice SQLite: {} chats | {} mensajes | {} contactos | {} mapeos LID | {} reacciones",
        s.store.chats, s.store.messages, s.store.contacts, s.store.lid_mappings, s.store.reactions
    );
    println!(
        "Uso ventana ({}h): {} llamadas | {} errores | {} bytes (~{} tokens estimados)",
        s.window_hours, s.total_calls, s.total_errors, s.total_response_bytes, s.total_est_tokens
    );

    if s.by_tool.is_empty() {
        println!("(sin llamadas registradas en la ventana)");
        return;
    }

    println!(
        "\n{:<26} {:>6} {:>6} {:>8} {:>8} {:>8} {:>10} {:>9}",
        "Herramienta", "Calls", "Errs", "Avg(ms)", "p50(ms)", "p95(ms)", "Bytes", "~Tokens"
    );
    println!("{}", "-".repeat(87));
    for t in &s.by_tool {
        println!(
            "{:<26} {:>6} {:>6} {:>8.2} {:>8.2} {:>8.2} {:>10} {:>9}",
            t.tool, t.calls, t.errors, t.avg_ms, t.p50_ms, t.p95_ms, t.total_bytes, t.est_tokens
        );
    }
}

async fn run_doctor(
    store_dir: PathBuf,
    api_url: Option<String>,
    api_token: Option<String>,
) -> anyhow::Result<()> {
    let mut warnings = 0u32;
    let mut failures = 0u32;

    println!(
        "=== whatsapp-mcp-rs v{} Doctor ===",
        env!("CARGO_PKG_VERSION")
    );
    println!("Store dir: {}", store_dir.display());
    let discovered_url = read_active_api_url(&store_dir);
    let resolved_url = resolve_api_url(&store_dir, api_url.as_deref(), DEFAULT_API_URL);
    let url_source = if api_url.as_deref().is_some_and(|s| !s.trim().is_empty()) {
        "CLI/env override"
    } else if discovered_url.is_some() {
        ".api_url autodiscovery"
    } else {
        "default port 18785"
    };
    println!("API URL: {} (origen: {})", resolved_url, url_source);
    if api_url_path(&store_dir).exists() && discovered_url.is_none() {
        println!("[WARN] .api_url existe pero está vacío");
        warnings += 1;
    }

    if store_dir.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&store_dir)?.permissions().mode() & 0o777;
            if mode == 0o700 {
                println!("[PASS] Permisos store_dir: {:03o}", mode);
            } else {
                println!("[WARN] Permisos store_dir: {:03o} (esperado 700)", mode);
                warnings += 1;
            }
        }
    } else {
        println!("[FAIL] store_dir no existe todavía");
        failures += 1;
    }

    let tok_path = api_token_path(&store_dir);
    if tok_path.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&tok_path)?.permissions().mode() & 0o777;
            if mode == 0o600 {
                println!("[PASS] Bearer token en .api_token ({:03o})", mode);
            } else {
                println!("[WARN] .api_token con permisos {:03o} (esperado 600)", mode);
                warnings += 1;
            }
        }
    } else {
        println!("[WARN] .api_token no encontrado");
        warnings += 1;
    }

    let msg_db = store_dir.join("messages.db");
    if msg_db.exists() {
        match SqliteMessageStore::open(&msg_db) {
            Ok(store) => match store.stats() {
                Ok(st) => {
                    println!(
                        "[PASS] messages.db WAL+FTS5: {} chats, {} msgs, {} contactos, {} LID mappings",
                        st.chats, st.messages, st.contacts, st.lid_mappings
                    );
                    if st.lid_mappings == 0 && store_dir.join("session.db").exists() {
                        println!(
                            "[WARN] lid_mappings=0 en messages.db (reinicia daemon para sincronizar)"
                        );
                        warnings += 1;
                    }
                }
                Err(e) => {
                    println!("[FAIL] Error leyendo stats SQLite: {e}");
                    failures += 1;
                }
            },
            Err(e) => {
                println!("[FAIL] No se pudo abrir messages.db: {e}");
                failures += 1;
            }
        }
    } else {
        println!("[WARN] messages.db aún no existe");
        warnings += 1;
    }

    let sess_db = store_dir.join("session.db");
    if sess_db.exists() {
        let own = SqliteMessageStore::read_own_pn_from_session_db(&sess_db);
        let own_lid = SqliteMessageStore::read_own_lid_from_session_db(&sess_db);
        let sess_health = SqliteMessageStore::read_session_health_from_session_db(&sess_db);
        println!(
            "[PASS] session.db presente (own_jid={:?}, own_lid={:?}, wa_app_version={:?}, fetched_at={:?}, pending_e2ee_retries={})",
            own,
            own_lid,
            sess_health.wa_app_version,
            sess_health.wa_version_fetched_at,
            sess_health.pending_e2ee_retries
        );
        if sess_health.pending_e2ee_retries > 0 {
            println!(
                "[WARN] Hay {} registro(s) en base_keys (reintentos E2EE pendientes; posible 'Waiting for this message')",
                sess_health.pending_e2ee_retries
            );
            warnings += 1;
        }
        if let Some(upd) =
            whatsapp_mcp_rs::domain::updater::StagedUpdater::read_status_from_disk(&store_dir)
            && upd.restart_pending
        {
            println!(
                "[INFO] Actualización v{} descargada y verificada por SHA-256 (reinicio pendiente bajo confirmación del usuario).",
                upd.available_version.as_deref().unwrap_or("unknown")
            );
        }
    } else {
        println!("[WARN] session.db no encontrado (requiere vinculación QR/código)");
        warnings += 1;
    }

    let token = load_existing_api_token(&store_dir, api_token.as_deref())?;
    let gateway = HttpWhatsAppGateway::new(resolved_url.clone(), token.clone());
    match gateway.health().await {
        Ok(h) => {
            println!(
                "[PASS] Daemon /api/health: status={:?}, jid={:?}, source={:?}, uptime={}s",
                h.protocol.status,
                h.protocol.connected_jid,
                h.protocol.version_source,
                h.protocol.uptime_seconds
            );
        }
        Err(e) => {
            println!("[FAIL] Daemon no responde en {}: {e}", resolved_url);
            failures += 1;
        }
    }

    let installed_browsers = detect_installed_browsers();
    if installed_browsers.is_empty() {
        println!(
            "[INFO] Ningún navegador de escritorio detectado; se usará el lanzador del sistema"
        );
    } else {
        println!(
            "[PASS] Navegadores detectados: {}",
            installed_browsers
                .iter()
                .map(|b| format!("{} ({})", b.choice.as_str(), b.binary.display()))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    for tool_bin in ["ffmpeg", "whisper"] {
        let found = which_in_path(tool_bin);
        if found {
            println!("[PASS] Binario opcional '{tool_bin}' disponible en PATH");
        } else {
            println!("[INFO] Binario opcional '{tool_bin}' no encontrado en PATH");
        }
    }

    println!(
        "\nResumen Doctor: {} fallos, {} advertencias",
        failures, warnings
    );
    if failures > 0 {
        std::process::exit(1);
    }
    Ok(())
}

fn read_hidden_secret(prompt: &str) -> anyhow::Result<String> {
    #[cfg(unix)]
    use std::io::IsTerminal;
    use std::io::Write;
    eprint!("{prompt}");
    let _ = std::io::stderr().flush();

    #[cfg(unix)]
    let disable_echo = std::io::stdin().is_terminal();
    #[cfg(unix)]
    if disable_echo {
        let _ = std::process::Command::new("stty").arg("-echo").status();
    }

    let mut line = String::new();
    let read_res = std::io::stdin().read_line(&mut line);

    #[cfg(unix)]
    if disable_echo {
        let _ = std::process::Command::new("stty").arg("echo").status();
        eprintln!();
    }

    read_res.context("failed reading secret code from stdin")?;
    Ok(line.trim_end_matches(&['\r', '\n'][..]).to_string())
}

fn run_set_lock_code(store_dir: PathBuf) -> anyhow::Result<()> {
    let code = read_hidden_secret("Ingresa el código secreto para chats restringidos: ")?;
    if code.is_empty() {
        anyhow::bail!("el código secreto no puede estar vacío");
    }
    let confirm = read_hidden_secret("Confirma el código secreto: ")?;
    if code != confirm {
        anyhow::bail!("los códigos no coinciden");
    }
    let stored = StoredSecretCode::create_local(&code)?;
    let serialized = serde_json::to_string(&stored)?;
    let store = SqliteMessageStore::open(&store_dir.join("messages.db"))
        .context("failed opening messages.db")?;
    store.set_metadata(CHAT_LOCK_META_KEY, &serialized)?;
    println!("Código secreto guardado de forma segura (PBKDF2-HMAC-SHA512) en messages.db.");
    Ok(())
}

async fn run_unlock(
    store_dir: PathBuf,
    api_url: Option<String>,
    api_token: Option<String>,
    ttl_seconds: u64,
) -> anyhow::Result<()> {
    let resolved_url = resolve_api_url(&store_dir, api_url.as_deref(), DEFAULT_API_URL);
    let token = load_existing_api_token(&store_dir, api_token.as_deref())
        .context("failed reading daemon API token")?;
    let code = read_hidden_secret("Código secreto para desbloquear chats restringidos: ")?;
    if code.is_empty() {
        anyhow::bail!("el código secreto no puede estar vacío");
    }
    let gateway = HttpWhatsAppGateway::new(resolved_url, token);
    let status = gateway
        .verify_locked_chats_code(&code, Some(ttl_seconds))
        .await
        .context("no se pudo desbloquear chats restringidos")?;
    println!(
        "Chats restringidos desbloqueados por {} segundos.",
        status.expires_in_seconds.unwrap_or(ttl_seconds)
    );
    Ok(())
}

async fn run_lock(
    store_dir: PathBuf,
    api_url: Option<String>,
    api_token: Option<String>,
) -> anyhow::Result<()> {
    let resolved_url = resolve_api_url(&store_dir, api_url.as_deref(), DEFAULT_API_URL);
    let token = load_existing_api_token(&store_dir, api_token.as_deref())
        .context("failed reading daemon API token")?;
    let gateway = HttpWhatsAppGateway::new(resolved_url, token);
    let res = gateway
        .lock_chats_session()
        .await
        .context("no se pudo cerrar la sesión de chats restringidos")?;
    println!("{}", res.message);
    Ok(())
}

fn run_browsers() {
    let installed = detect_installed_browsers();
    if installed.is_empty() {
        println!(
            "No supported desktop browsers (Chrome, Chromium, Brave, Edge, Firefox, Safari) detected."
        );
        println!("Fallback: system opener (`--browser system`) or pass `--browser-bin <PATH>`.");
        return;
    }
    println!("Detected browsers:");
    for b in installed {
        println!(
            "  - {:<8} [{}] {}",
            b.choice.as_str(),
            b.engine.as_str(),
            b.binary.display()
        );
    }
}

fn run_vault(action: VaultCommand) -> anyhow::Result<()> {
    match action {
        VaultCommand::Export {
            store_dir,
            output,
            passphrase,
            encrypt,
        } => {
            let store = SqliteMessageStore::open(&store_dir.join("messages.db"))
                .context("failed opening SQLite message store")?;
            let report = export_vault_with_options(&store, &output, passphrase.as_deref(), encrypt)
                .context("vault export failed")?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            Ok(())
        }
        VaultCommand::Merge {
            store_dir,
            input,
            passphrase,
        } => {
            let store = SqliteMessageStore::open(&store_dir.join("messages.db"))
                .context("failed opening SQLite message store")?;
            let report =
                merge_vault(&store, &input, passphrase.as_deref()).context("vault merge failed")?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            Ok(())
        }
    }
}

fn which_in_path(bin: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| dir.join(bin).is_file())
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).expect("failed installing SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

fn resolve_read_only_api_token(
    primary: Option<String>,
    legacy_env: Option<String>,
) -> Option<String> {
    primary
        .filter(|s| !s.trim().is_empty())
        .or_else(|| legacy_env.filter(|s| !s.trim().is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_binds_canonical_read_only_api_token_and_vault_encrypt_env_vars() {
        let cmd = Cli::command();
        let daemon = cmd
            .find_subcommand("daemon")
            .expect("daemon subcommand must exist");
        let ro_arg = daemon
            .get_arguments()
            .find(|a| a.get_id() == "read_only_api_token")
            .expect("read_only_api_token argument must exist");
        assert_eq!(
            ro_arg.get_env().and_then(|v| v.to_str()),
            Some("WA_MCP_READ_ONLY_API_TOKEN")
        );

        let vault = cmd
            .find_subcommand("vault")
            .expect("vault subcommand must exist");
        let export = vault
            .find_subcommand("export")
            .expect("vault export subcommand must exist");
        let enc_arg = export
            .get_arguments()
            .find(|a| a.get_id() == "encrypt")
            .expect("encrypt argument must exist");
        assert_eq!(
            enc_arg.get_env().and_then(|v| v.to_str()),
            Some("WA_VAULT_ENCRYPT")
        );
    }

    #[test]
    fn resolve_read_only_api_token_prefers_canonical_and_falls_back_to_legacy() {
        assert_eq!(
            resolve_read_only_api_token(
                Some("primary-ro-token".to_string()),
                Some("legacy".to_string())
            ),
            Some("primary-ro-token".to_string())
        );
        assert_eq!(
            resolve_read_only_api_token(None, Some("legacy-ro-token".to_string())),
            Some("legacy-ro-token".to_string())
        );
        assert_eq!(
            resolve_read_only_api_token(Some("   ".to_string()), Some("   ".to_string())),
            None
        );
    }
}

//! Stdio MCP server subcommand.

use std::sync::Arc;

use anyhow::Context;
use rmcp::{ServiceExt, transport::stdio};
use tracing::info;

use super::args::McpCliArgs;
use super::{SecurityBuildInput, build_security_policy};
use whatsapp_mcp_rs::adapters::http_gateway::HttpWhatsAppGateway;
use whatsapp_mcp_rs::config::{AppConfig, DEFAULT_API_URL, ToolsetsFilter};
use whatsapp_mcp_rs::domain::security::{
    AllowedHostsPolicy, load_existing_api_token, resolve_api_url,
};
use whatsapp_mcp_rs::domain::telemetry::AuditLogger;
use whatsapp_mcp_rs::mcp::server::WhatsAppMcpServer;
use whatsapp_mcp_rs::ports::gateway::WhatsAppGateway;
use whatsapp_mcp_rs::storage::sqlite::SqliteMessageStore;

pub async fn run_mcp(args: McpCliArgs) -> anyhow::Result<()> {
    let toolsets = ToolsetsFilter::parse(&args.toolsets).context("invalid --toolsets")?;
    let token = load_existing_api_token(&args.store_dir, args.api_token.as_deref())
        .context("failed reading API token")?;
    let resolved_url = resolve_api_url(&args.store_dir, args.api_url.as_deref(), DEFAULT_API_URL);
    let security = build_security_policy(SecurityBuildInput {
        read_only: args.read_only,
        allow_recipients: args.allow_recipients.as_deref(),
        allow_chats: args.allow_chats.as_deref(),
        send_dirs: args.send_dirs.as_deref(),
        store_dir: &args.store_dir,
        confirm_send: args.confirm_send,
        scrub_inbound: !args.no_scrub,
        untrusted_fence: &args.untrusted_fence,
        allowed_hosts: AllowedHostsPolicy::default(),
        max_sends_per_minute: (args.max_sends_per_minute > 0).then_some(args.max_sends_per_minute),
        max_sends_per_day: (args.max_sends_per_day > 0).then_some(args.max_sends_per_day),
        kill_switch: args.kill_switch,
        send_jitter_ms: (args.send_jitter_ms > 0).then_some(args.send_jitter_ms),
        max_media_mb: (args.max_media_mb > 0).then_some(args.max_media_mb),
        read_only_api_token: None,
        dedup_window_secs: (args.dedup_window_secs > 0).then_some(args.dedup_window_secs),
    })?;

    let config = AppConfig {
        store_dir: args.store_dir.clone(),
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

    let audit = AuditLogger::new(&args.store_dir).ok().map(Arc::new);
    let allow_url_reload = args
        .api_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_none();
    let allow_token_reload = args
        .api_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_none();
    let gateway: Arc<dyn WhatsAppGateway> = Arc::new(
        HttpWhatsAppGateway::new(resolved_url.clone(), token)
            .with_store_discovery(args.store_dir.clone(), allow_url_reload, allow_token_reload)
            .with_caller_audit(audit.is_some()),
    );
    let server = WhatsAppMcpServer::new_with_options(
        store,
        gateway,
        security,
        toolsets,
        audit,
        "mcp-stdio".to_string(),
        args.store_dir,
    );

    info!(
        api_url = %resolved_url,
        read_only = args.read_only,
        confirm_send = args.confirm_send,
        tools = server.active_tools().len(),
        "starting WhatsApp MCP server on stdio"
    );
    let running = server.serve(stdio()).await?;
    running.waiting().await?;
    Ok(())
}

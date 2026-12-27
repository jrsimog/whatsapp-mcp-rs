//! CLI subcommand for querying an individual contact's WhatsApp presence.

use std::path::PathBuf;

use anyhow::Context;

use whatsapp_mcp_rs::adapters::http_gateway::HttpWhatsAppGateway;
use whatsapp_mcp_rs::config::DEFAULT_API_URL;
use whatsapp_mcp_rs::domain::presence::PresenceWaitSecs;
use whatsapp_mcp_rs::domain::security::{load_existing_api_token, resolve_api_url};
use whatsapp_mcp_rs::ports::gateway::WhatsAppGateway;

/// Queries `/api/presence` on the running daemon and prints the JSON response.
pub async fn run_presence(
    target: String,
    wait_seconds: u32,
    store_dir: PathBuf,
    api_url: Option<String>,
    api_token: Option<String>,
) -> anyhow::Result<()> {
    let wait_secs = PresenceWaitSecs::try_from(wait_seconds).context("invalid --wait-seconds")?;
    let token = load_existing_api_token(&store_dir, api_token.as_deref())
        .context("failed reading API token")?;
    let resolved_url = resolve_api_url(&store_dir, api_url.as_deref(), DEFAULT_API_URL);
    let gateway = HttpWhatsAppGateway::new(resolved_url, token);
    let info = gateway.check_presence(&target, wait_secs).await?;
    println!("{}", serde_json::to_string_pretty(&info)?);
    Ok(())
}

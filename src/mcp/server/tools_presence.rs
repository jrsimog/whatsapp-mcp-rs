//! Individual contact presence probe MCP tool with strict zero-oracle lock handling.

use std::time::Instant;

use rmcp::{
    ErrorData as McpError, handler::server::wrapper::Parameters, model::CallToolResult, tool,
    tool_router,
};

use super::args::CheckPresenceArgs;
use super::{WhatsAppMcpServer, json_ok, to_mcp_err};
use crate::domain::models::PresenceInfo;
use crate::domain::presence::{
    PresenceWaitSecs, STEALTH_PRESENCE_NOTE, pace_locked_presence_response, validate_presence_jid,
};

#[tool_router(router = presence_router, vis = "pub(super)")]
impl WhatsAppMcpServer {
    #[tool(
        description = "Check an individual contact's online presence or last seen timestamp (subject to WhatsApp privacy reciprocity and stealth presence). Groups, newsletters, and broadcasts are rejected.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn check_presence(
        &self,
        Parameters(args): Parameters<CheckPresenceArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.jid.clone();
        let res = async {
            let wait_secs =
                PresenceWaitSecs::try_from(args.wait_seconds.unwrap_or(3)).map_err(to_mcp_err)?;
            let normalized = validate_presence_jid(&args.jid).map_err(to_mcp_err)?;
            self.check_chat_read(&normalized)?;

            let include_locked = self.locked_chats_unlocked().await;
            let candidates = self.store.resolve_jid_equivalents(&normalized);
            if !include_locked
                && candidates
                    .iter()
                    .any(|c| !matches!(self.store.is_chat_locked(c), Ok(false)))
            {
                let health = self.gateway.health().await.map_err(to_mcp_err)?;
                pace_locked_presence_response(
                    &self.presence_cooldown,
                    &candidates,
                    &normalized,
                    health.protocol.status,
                    wait_secs,
                )
                .await;
                let note = if health.protocol.stealth_presence == Some(true) {
                    STEALTH_PRESENCE_NOTE
                } else {
                    ""
                };
                return json_ok(&PresenceInfo::unknown(normalized, note));
            }

            let out = self
                .gateway
                .check_presence(&normalized, wait_secs)
                .await
                .map_err(to_mcp_err)?;
            if !self.locked_chats_unlocked().await
                && candidates
                    .iter()
                    .any(|c| !matches!(self.store.is_chat_locked(c), Ok(false)))
            {
                let health = self.gateway.health().await.map_err(to_mcp_err)?;
                let note = if health.protocol.stealth_presence == Some(true) {
                    STEALTH_PRESENCE_NOTE
                } else {
                    ""
                };
                return json_ok(&PresenceInfo::unknown(normalized, note));
            }
            json_ok(&out)
        }
        .await;
        self.record_outcome("check_presence", start, Some(&target), false, res)
    }
}

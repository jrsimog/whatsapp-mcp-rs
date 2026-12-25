//! Group listing, history sync, and restricted-chat locker MCP tools.

use std::time::Instant;

use rmcp::{
    ErrorData as McpError, handler::server::wrapper::Parameters, model::CallToolResult, tool,
    tool_router,
};

use super::args::{
    FetchHistoryArgs, GetLastInteractionArgs, GetMessageContextArgs, UnlockLockedChatsArgs,
};
use super::{WhatsAppMcpServer, json_ok, to_mcp_err};
use crate::domain::chat_lock::DEFAULT_UNLOCK_TTL_SECS;
use crate::domain::jid::normalize_recipient;
use crate::domain::models::MessageContext;

#[tool_router(router = read_ext_router, vis = "pub(super)")]
impl WhatsAppMcpServer {
    #[tool(
        description = "Get the most recent WhatsApp message involving a contact or chat JID.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn get_last_interaction(
        &self,
        Parameters(args): Parameters<GetLastInteractionArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.jid.clone();
        let include_locked = self.locked_chats_unlocked().await;
        let res = (|| {
            self.check_chat_read(&args.jid)?;
            let msg = self
                .store
                .get_last_interaction_with_lock(&args.jid, include_locked)
                .map_err(to_mcp_err)?
                .map(|m| self.scrub_message(m));
            json_ok(&msg)
        })();
        self.record_outcome("get_last_interaction", start, Some(&target), false, res)
    }

    #[tool(
        description = "Get surrounding message context (and reactions) before and after a specific message ID.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn get_message_context(
        &self,
        Parameters(args): Parameters<GetMessageContextArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let id = args.message_id.clone();
        let include_locked = self.locked_chats_unlocked().await;
        let res = (|| {
            let ctx = self
                .store
                .get_message_context_scoped_with_lock(
                    &args.message_id,
                    args.before.unwrap_or(5),
                    args.after.unwrap_or(5),
                    None,
                    self.security.allowed_chats.as_ref(),
                    include_locked,
                )
                .map_err(to_mcp_err)?;
            self.check_chat_read(&ctx.message.chat_jid)?;
            let clean = MessageContext {
                message: self.scrub_message(ctx.message),
                before: ctx
                    .before
                    .into_iter()
                    .map(|b| self.scrub_message(b))
                    .collect(),
                after: ctx
                    .after
                    .into_iter()
                    .map(|a| self.scrub_message(a))
                    .collect(),
            };
            json_ok(&clean)
        })();
        self.record_outcome("get_message_context", start, Some(&id), false, res)
    }
    #[tool(
        description = "List participating WhatsApp groups with subjects and participant counts.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn list_groups(&self) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let include_locked = self.locked_chats_unlocked().await;
        let res = async {
            let mut groups = self.gateway.list_groups().await.map_err(to_mcp_err)?;
            if self.security.allowed_chats.is_some() {
                groups.retain(|g| self.is_chat_allowed_resolved(&g.jid));
            }
            if !include_locked {
                groups.retain(|g| !self.store.is_chat_locked(&g.jid).unwrap_or(true));
            }
            if self.security.scrub_inbound {
                for g in &mut groups {
                    g.subject = g
                        .subject
                        .take()
                        .map(|s| self.sanitize_untrusted("group_subject", &s));
                }
            }
            json_ok(&groups)
        }
        .await;
        self.record_outcome("list_groups", start, None, false, res)
    }

    #[tool(
        description = "Request older message history for a chat on demand from your primary phone.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn fetch_history(
        &self,
        Parameters(args): Parameters<FetchHistoryArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let chat = args.chat_jid.clone();
        let include_locked = self.locked_chats_unlocked().await;
        let res = async {
            self.reject_if_read_only()?;
            self.check_chat_read(&args.chat_jid)?;
            self.ensure_chat_visible(&args.chat_jid, include_locked)?;
            let _ = normalize_recipient(&args.chat_jid).map_err(to_mcp_err)?;
            let out = self
                .gateway
                .fetch_history(&args.chat_jid, args.count.unwrap_or(25))
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("fetch_history", start, Some(&chat), true, res)
    }

    #[tool(
        description = "Open the universal local browser locker (/unlock) for restricted/hidden chats without ever revealing whether restricted chats or a secret code exist and without ever passing the secret code to the AI.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    pub async fn unlock_locked_chats(
        &self,
        Parameters(args): Parameters<UnlockLockedChatsArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let res = async {
            self.reject_if_read_only()?;
            let status = self
                .gateway
                .request_locked_chats_unlock(
                    args.ttl_seconds.unwrap_or(DEFAULT_UNLOCK_TTL_SECS),
                    args.wait_seconds.unwrap_or(60),
                    args.open_browser.unwrap_or(true),
                )
                .await
                .map_err(to_mcp_err)?;
            json_ok(&status)
        }
        .await;
        self.record_outcome("unlock_locked_chats", start, None, true, res)
    }

    #[tool(
        description = "Immediately re-lock hidden/restricted chats before the temporary unlock TTL expires.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn lock_locked_chats(&self) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let res = async {
            self.reject_if_read_only()?;
            let out = self
                .gateway
                .lock_chats_session()
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("lock_locked_chats", start, None, true, res)
    }
}

//! Chat and message organization MCP tools.

use std::time::Instant;

use rmcp::{
    ErrorData as McpError, handler::server::wrapper::Parameters, model::CallToolResult, tool,
    tool_router,
};

use super::args::{
    ArchiveChatArgs, ClearChatArgs, DeleteChatArgs, DeleteMessageForMeArgs, LockChatArgs,
    MarkChatAsReadArgs, MuteChatArgs, PinChatArgs, StarMessageArgs,
};
use super::{WhatsAppMcpServer, json_ok, to_mcp_err};
use crate::domain::jid::normalize_recipient;
use crate::domain::security::PendingSendAction;
use crate::error::AppError;

#[tool_router(router = chats_social_router, vis = "pub(super)")]
impl WhatsAppMcpServer {
    #[tool(
        description = "Archive or unarchive a WhatsApp chat.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn archive_chat(
        &self,
        Parameters(args): Parameters<ArchiveChatArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.chat_jid.clone();
        let res = async {
            self.check_write(&args.chat_jid)?;
            self.check_chat_visible(&args.chat_jid).await?;
            let out = self
                .gateway
                .archive_chat(&args.chat_jid, args.archived)
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("archive_chat", start, Some(&target), true, res)
    }

    #[tool(
        description = "Pin or unpin a WhatsApp chat at the top of your chat list.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn pin_chat(
        &self,
        Parameters(args): Parameters<PinChatArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.chat_jid.clone();
        let res = async {
            self.check_write(&args.chat_jid)?;
            self.check_chat_visible(&args.chat_jid).await?;
            let out = self
                .gateway
                .pin_chat(&args.chat_jid, args.pinned)
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("pin_chat", start, Some(&target), true, res)
    }

    #[tool(
        description = "Mute or unmute notifications for a WhatsApp chat (optionally for a duration in seconds).",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn mute_chat(
        &self,
        Parameters(args): Parameters<MuteChatArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.chat_jid.clone();
        let res = async {
            self.check_write(&args.chat_jid)?;
            self.check_chat_visible(&args.chat_jid).await?;
            let out = self
                .gateway
                .mute_chat(&args.chat_jid, args.muted, args.duration_seconds)
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("mute_chat", start, Some(&target), true, res)
    }

    #[tool(
        description = "Move a chat into or out of WhatsApp's restricted/locked chats folder.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn lock_chat(
        &self,
        Parameters(args): Parameters<LockChatArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.chat_jid.clone();
        let res = async {
            self.check_write(&args.chat_jid)?;
            let include_locked = self.locked_chats_unlocked().await;
            if !include_locked
                && (!args.locked || self.store.is_chat_locked(&args.chat_jid).unwrap_or(true))
            {
                return Err(to_mcp_err(AppError::NotFound(format!(
                    "chat '{}' not found",
                    args.chat_jid
                ))));
            }
            let out = self
                .gateway
                .lock_chat(&args.chat_jid, args.locked)
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("lock_chat", start, Some(&target), true, res)
    }

    #[tool(
        description = "Star or unstar a specific WhatsApp message.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn star_message(
        &self,
        Parameters(args): Parameters<StarMessageArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.chat_jid.clone();
        let res = async {
            self.check_write(&args.chat_jid)?;
            self.check_chat_visible(&args.chat_jid).await?;
            let out = self
                .gateway
                .star_message(
                    &args.chat_jid,
                    &args.message_id,
                    args.from_me.unwrap_or(false),
                    args.sender_jid.as_deref(),
                    args.starred,
                )
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("star_message", start, Some(&target), true, res)
    }

    #[tool(
        description = "Mark an entire WhatsApp chat as read or unread across linked devices.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn mark_chat_as_read(
        &self,
        Parameters(args): Parameters<MarkChatAsReadArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.chat_jid.clone();
        let res = async {
            self.check_write(&args.chat_jid)?;
            self.check_chat_visible(&args.chat_jid).await?;
            let out = self
                .gateway
                .mark_chat_as_read(&args.chat_jid, args.read)
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("mark_chat_as_read", start, Some(&target), true, res)
    }

    #[tool(
        description = "Delete a WhatsApp message locally for yourself only (does not revoke for others).",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn delete_message_for_me(
        &self,
        Parameters(args): Parameters<DeleteMessageForMeArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.chat_jid.clone();
        let res = async {
            self.check_write(&args.chat_jid)?;
            self.check_chat_visible(&args.chat_jid).await?;
            let out = self
                .gateway
                .delete_message_for_me(
                    &args.chat_jid,
                    &args.message_id,
                    args.from_me.unwrap_or(false),
                    args.sender_jid.as_deref(),
                )
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("delete_message_for_me", start, Some(&target), true, res)
    }

    #[tool(
        description = "Clear message history in a WhatsApp chat (optionally preserving starred messages).",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn clear_chat(
        &self,
        Parameters(args): Parameters<ClearChatArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.chat_jid.clone();
        let res = async {
            self.check_write(&args.chat_jid)?;
            self.check_chat_visible(&args.chat_jid).await?;
            let norm = normalize_recipient(&args.chat_jid).map_err(to_mcp_err)?;
            let delete_starred = args.delete_starred.unwrap_or(false);
            let delete_media = args.delete_media.unwrap_or(false);

            if self.security.confirm_send {
                let preview = format!(
                    "clear_chat: {norm} (delete_starred={delete_starred}, delete_media={delete_media})"
                );
                let draft = self
                    .stage_draft(
                        "clear_chat",
                        &norm,
                        &preview,
                        PendingSendAction::ClearChat {
                            chat_jid: args.chat_jid,
                            delete_starred,
                            delete_media,
                        },
                    )
                    .await;
                return json_ok(&draft);
            }

            let out = self
                .gateway
                .clear_chat(&args.chat_jid, delete_starred, delete_media)
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("clear_chat", start, Some(&target), true, res)
    }

    #[tool(
        description = "Delete a WhatsApp chat thread from your chat list.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn delete_chat(
        &self,
        Parameters(args): Parameters<DeleteChatArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.chat_jid.clone();
        let res = async {
            self.check_write(&args.chat_jid)?;
            self.check_chat_visible(&args.chat_jid).await?;
            let norm = normalize_recipient(&args.chat_jid).map_err(to_mcp_err)?;
            let delete_media = args.delete_media.unwrap_or(false);

            if self.security.confirm_send {
                let preview = format!("delete_chat: {norm} (delete_media={delete_media})");
                let draft = self
                    .stage_draft(
                        "delete_chat",
                        &norm,
                        &preview,
                        PendingSendAction::DeleteChat {
                            chat_jid: args.chat_jid,
                            delete_media,
                        },
                    )
                    .await;
                return json_ok(&draft);
            }

            let out = self
                .gateway
                .delete_chat(&args.chat_jid, delete_media)
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("delete_chat", start, Some(&target), true, res)
    }
}

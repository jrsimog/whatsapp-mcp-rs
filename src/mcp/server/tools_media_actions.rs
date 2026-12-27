//! Media download and message mutation MCP tools.

mod download;

use std::time::Instant;

use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, ContentBlock},
    tool, tool_router,
};

use super::args::{
    DeleteMessageArgs, DownloadMediaArgs, EditMessageArgs, ForwardMessageArgs, MarkReadArgs,
    ReactMessageArgs,
};
use super::{WhatsAppMcpServer, json_ok, to_mcp_err};
use crate::domain::jid::normalize_recipient;
use crate::domain::security::{PendingSendAction, protect_untrusted_content};
use download::{DownloadFlags, build_download_blocks};

#[tool_router(router = media_actions_router, vis = "pub(super)")]
impl WhatsAppMcpServer {
    #[tool(
        description = "Download decrypted media from a stored WhatsApp message (auto-recovers expired CDN links, optionally transcribes audio via Whisper, or returns inline image content for vision models).",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn download_media(
        &self,
        Parameters(args): Parameters<DownloadMediaArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.chat_jid.clone();
        let include_locked = self.locked_chats_unlocked().await;
        let res = async {
            self.check_chat_read(&args.chat_jid)?;
            self.ensure_chat_visible(&args.chat_jid, include_locked)?;
            let _ = normalize_recipient(&args.chat_jid).map_err(to_mcp_err)?;
            let flags = DownloadFlags::from_args(&args);
            let mut out = self
                .gateway
                .download_media(&args.message_id, &args.chat_jid, flags.transcribe)
                .await
                .map_err(to_mcp_err)?;

            let raw_transcript = out.transcript.clone();
            let mut security_report = None;
            if self.security.scrub_inbound
                && let Some(ref raw) = raw_transcript
            {
                let protected = protect_untrusted_content("audio_transcript", raw, true);
                out.transcript = Some(protected.wrapped_text);
                security_report = Some(protected.report);
            }

            let mut payload = serde_json::to_value(&out).map_err(|e| {
                McpError::internal_error(format!("failed serializing response: {e}"), None)
            })?;
            let mut blocks = build_download_blocks(
                self,
                &args,
                flags,
                &out,
                raw_transcript.as_deref(),
                &mut payload,
                security_report,
            )
            .await?;

            let text = serde_json::to_string(&payload).map_err(|e| {
                McpError::internal_error(format!("failed serializing response: {e}"), None)
            })?;
            blocks.insert(0, ContentBlock::text(text));
            Ok(CallToolResult::success(blocks))
        }
        .await;
        self.record_outcome("download_media", start, Some(&target), false, res)
    }

    #[tool(
        description = "React with an emoji to a WhatsApp message (pass empty string to remove your reaction).",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn react_message(
        &self,
        Parameters(args): Parameters<ReactMessageArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.chat_jid.clone();
        let res = async {
            self.check_write(&args.chat_jid)?;
            self.check_chat_visible(&args.chat_jid).await?;
            let _ = normalize_recipient(&args.chat_jid).map_err(to_mcp_err)?;
            let react_payload = format!("{}|{}", args.message_id, args.emoji);
            let in_flight = self
                .security
                .begin_outbound_mutation("react_message", &args.chat_jid, &react_payload)
                .map_err(to_mcp_err)?;
            let out = self
                .gateway
                .react_message(
                    &args.chat_jid,
                    &args.message_id,
                    &args.emoji,
                    args.sender_jid.as_deref(),
                    args.from_me.unwrap_or(false),
                )
                .await
                .map_err(to_mcp_err)?;
            in_flight.mark_committed();
            json_ok(&out)
        }
        .await;
        self.record_outcome("react_message", start, Some(&target), true, res)
    }

    #[tool(
        description = "Edit the text of a previously sent WhatsApp message.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn edit_message(
        &self,
        Parameters(args): Parameters<EditMessageArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.chat_jid.clone();
        let res = async {
            self.check_write(&args.chat_jid)?;
            self.check_chat_visible(&args.chat_jid).await?;
            let _ = normalize_recipient(&args.chat_jid).map_err(to_mcp_err)?;
            let edit_payload = format!("{}|{}", args.message_id, args.new_text);
            let in_flight = self
                .security
                .begin_outbound_mutation("edit_message", &args.chat_jid, &edit_payload)
                .map_err(to_mcp_err)?;
            let out = self
                .gateway
                .edit_message(&args.chat_jid, &args.message_id, &args.new_text)
                .await
                .map_err(to_mcp_err)?;
            in_flight.mark_committed();
            json_ok(&out)
        }
        .await;
        self.record_outcome("edit_message", start, Some(&target), true, res)
    }

    #[tool(
        description = "Revoke/delete a WhatsApp message for everyone (your own, or as group admin with admin_sender_jid).",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn delete_message(
        &self,
        Parameters(args): Parameters<DeleteMessageArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.chat_jid.clone();
        let res = async {
            self.check_write(&args.chat_jid)?;
            self.check_chat_visible(&args.chat_jid).await?;
            let norm = normalize_recipient(&args.chat_jid).map_err(to_mcp_err)?;

            if self.security.confirm_send {
                let preview = format!("delete_message: {}", args.message_id);
                let draft = self
                    .stage_draft(
                        "delete_message",
                        &norm,
                        &preview,
                        PendingSendAction::DeleteMessage {
                            chat_jid: args.chat_jid,
                            message_id: args.message_id,
                            admin_sender_jid: args.admin_sender_jid,
                        },
                    )
                    .await;
                return json_ok(&draft);
            }

            let in_flight = self
                .security
                .begin_outbound_mutation("delete_message", &args.chat_jid, &args.message_id)
                .map_err(to_mcp_err)?;
            let out = self
                .gateway
                .delete_message(
                    &args.chat_jid,
                    &args.message_id,
                    args.admin_sender_jid.as_deref(),
                )
                .await
                .map_err(to_mcp_err)?;
            in_flight.mark_committed();
            json_ok(&out)
        }
        .await;
        self.record_outcome("delete_message", start, Some(&target), true, res)
    }

    #[tool(
        description = "Forward an existing stored text or media message to another recipient without re-uploading media.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn forward_message(
        &self,
        Parameters(args): Parameters<ForwardMessageArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.target_recipient.clone();
        let res = async {
            self.check_chat_read(&args.source_chat_jid)?;
            self.check_chat_visible(&args.source_chat_jid).await?;
            self.check_write(&args.target_recipient)?;
            self.check_chat_visible(&args.target_recipient).await?;
            let _ = normalize_recipient(&args.source_chat_jid).map_err(to_mcp_err)?;
            let norm_target = normalize_recipient(&args.target_recipient).map_err(to_mcp_err)?;

            if self.security.confirm_send {
                let preview = format!("forward {} -> {norm_target}", args.message_id);
                let draft = self
                    .stage_draft(
                        "forward_message",
                        &norm_target,
                        &preview,
                        PendingSendAction::ForwardMessage {
                            source_chat_jid: args.source_chat_jid,
                            message_id: args.message_id,
                            target_recipient: args.target_recipient,
                        },
                    )
                    .await;
                return json_ok(&draft);
            }

            let fwd_payload = format!("{}|{}", args.source_chat_jid, args.message_id);
            let in_flight = self
                .security
                .begin_outbound_mutation("forward_message", &args.target_recipient, &fwd_payload)
                .map_err(to_mcp_err)?;
            let out = self
                .dispatch_outbound_forward(
                    &args.source_chat_jid,
                    &args.target_recipient,
                    self.gateway.forward_message(
                        &args.source_chat_jid,
                        &args.message_id,
                        &args.target_recipient,
                    ),
                )
                .await?;
            in_flight.mark_committed();
            json_ok(&out)
        }
        .await;
        self.record_outcome("forward_message", start, Some(&target), true, res)
    }

    #[tool(
        description = "Send read receipts for one or more WhatsApp message IDs in a chat.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn mark_read(
        &self,
        Parameters(args): Parameters<MarkReadArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.chat_jid.clone();
        let res = async {
            self.check_write(&args.chat_jid)?;
            self.check_chat_visible(&args.chat_jid).await?;
            let _ = normalize_recipient(&args.chat_jid).map_err(to_mcp_err)?;
            let out = self
                .gateway
                .mark_read(
                    &args.chat_jid,
                    &args.message_ids,
                    args.sender_jid.as_deref(),
                )
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("mark_read", start, Some(&target), true, res)
    }
}

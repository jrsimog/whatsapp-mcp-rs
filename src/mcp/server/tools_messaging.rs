//! Outbound text, file, audio, and poll messaging MCP tools.

use std::time::Instant;

use rmcp::{
    ErrorData as McpError, handler::server::wrapper::Parameters, model::CallToolResult, tool,
    tool_router,
};

use super::args::{SendAudioMessageArgs, SendFileArgs, SendMessageArgs, SendPollArgs};
use super::{WhatsAppMcpServer, json_ok, to_mcp_err};
use crate::domain::jid::normalize_recipient;
use crate::domain::security::PendingSendAction;

#[tool_router(router = messaging_router, vis = "pub(super)")]
impl WhatsAppMcpServer {
    #[tool(
        description = "Send a text message to a WhatsApp phone number or JID, optionally quoting a message, mentioning users, or showing typing indicator.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn send_message(
        &self,
        Parameters(args): Parameters<SendMessageArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.recipient.clone();
        let res = async {
            self.check_write(&args.recipient)?;
            self.check_chat_visible(&args.recipient).await?;
            self.check_reply_quote(&args.recipient, args.reply_to_message_id.as_deref())
                .await?;
            let norm = normalize_recipient(&args.recipient).map_err(to_mcp_err)?;
            let mentions = args.mentions.unwrap_or_default();
            let typing_seconds = args.typing_seconds.unwrap_or(0);

            if self.security.confirm_send {
                let preview = args.message.clone();
                let draft = self
                    .stage_draft(
                        "send_message",
                        &norm,
                        &preview,
                        PendingSendAction::SendText {
                            recipient: args.recipient,
                            message: args.message,
                            reply_to_message_id: args.reply_to_message_id,
                            mentions,
                            typing_seconds,
                        },
                    )
                    .await;
                return json_ok(&draft);
            }

            let in_flight = self
                .security
                .begin_outbound_mutation("send_message", &args.recipient, &args.message)
                .map_err(to_mcp_err)?;
            let out = self
                .dispatch_outbound_with_quote(
                    &args.recipient,
                    args.reply_to_message_id.as_deref(),
                    self.gateway.send_text(
                        &args.recipient,
                        &args.message,
                        args.reply_to_message_id.as_deref(),
                        &mentions,
                        typing_seconds,
                    ),
                )
                .await?;
            in_flight.mark_committed();
            json_ok(&out)
        }
        .await;
        self.record_outcome("send_message", start, Some(&target), true, res)
    }

    #[tool(
        description = "Send an image, video, audio, or document file (including uncompressed as_document or ephemeral view_once) via WhatsApp.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn send_file(
        &self,
        Parameters(args): Parameters<SendFileArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.recipient.clone();
        let res = async {
            self.check_write(&args.recipient)?;
            self.check_chat_visible(&args.recipient).await?;
            self.check_reply_quote(&args.recipient, args.reply_to_message_id.as_deref())
                .await?;
            let norm = normalize_recipient(&args.recipient).map_err(to_mcp_err)?;
            let canon = self
                .security
                .check_send_file_allowed(&args.media_path)
                .map_err(to_mcp_err)?;
            let safe_path = canon.to_string_lossy().to_string();
            let as_document = args.as_document.unwrap_or(false);
            let view_once = args.view_once.unwrap_or(false);
            if as_document && view_once {
                return Err(McpError::invalid_params(
                    "as_document and view_once cannot both be true",
                    None,
                ));
            }

            if self.security.confirm_send {
                let preview = format!("file: {safe_path}");
                let draft = self
                    .stage_draft(
                        "send_file",
                        &norm,
                        &preview,
                        PendingSendAction::SendFile {
                            recipient: args.recipient,
                            media_path: safe_path,
                            caption: args.caption,
                            reply_to_message_id: args.reply_to_message_id,
                            as_document,
                            view_once,
                        },
                    )
                    .await;
                return json_ok(&draft);
            }

            let dedup_payload = format!(
                "{}|{}|{}|{as_document}|{view_once}",
                safe_path,
                args.caption.as_deref().unwrap_or(""),
                args.reply_to_message_id.as_deref().unwrap_or("")
            );
            let in_flight = self
                .security
                .begin_outbound_mutation("send_file", &args.recipient, &dedup_payload)
                .map_err(to_mcp_err)?;
            let out = self
                .dispatch_outbound_with_quote(
                    &args.recipient,
                    args.reply_to_message_id.as_deref(),
                    self.gateway.send_file_with_options(
                        &args.recipient,
                        &safe_path,
                        args.caption.as_deref(),
                        args.reply_to_message_id.as_deref(),
                        as_document,
                        view_once,
                    ),
                )
                .await?;
            in_flight.mark_committed();
            json_ok(&out)
        }
        .await;
        self.record_outcome("send_file", start, Some(&target), true, res)
    }

    #[tool(
        description = "Send an audio file as a WhatsApp voice message (Ogg Opus PTT), optionally quoting a message or as view_once.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn send_audio_message(
        &self,
        Parameters(args): Parameters<SendAudioMessageArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.recipient.clone();
        let res = async {
            self.check_write(&args.recipient)?;
            self.check_chat_visible(&args.recipient).await?;
            self.check_reply_quote(&args.recipient, args.reply_to_message_id.as_deref())
                .await?;
            let norm = normalize_recipient(&args.recipient).map_err(to_mcp_err)?;
            let canon = self
                .security
                .check_send_file_allowed(&args.media_path)
                .map_err(to_mcp_err)?;
            let safe_path = canon.to_string_lossy().to_string();
            let view_once = args.view_once.unwrap_or(false);

            if self.security.confirm_send {
                let preview = format!("audio: {safe_path}");
                let draft = self
                    .stage_draft(
                        "send_audio_message",
                        &norm,
                        &preview,
                        PendingSendAction::SendAudio {
                            recipient: args.recipient,
                            media_path: safe_path,
                            reply_to_message_id: args.reply_to_message_id,
                            view_once,
                        },
                    )
                    .await;
                return json_ok(&draft);
            }

            let dedup_payload = format!(
                "{}|{}|{view_once}",
                safe_path,
                args.reply_to_message_id.as_deref().unwrap_or("")
            );
            let in_flight = self
                .security
                .begin_outbound_mutation("send_audio_message", &args.recipient, &dedup_payload)
                .map_err(to_mcp_err)?;
            let out = self
                .dispatch_outbound_with_quote(
                    &args.recipient,
                    args.reply_to_message_id.as_deref(),
                    self.gateway.send_audio_with_options(
                        &args.recipient,
                        &safe_path,
                        args.reply_to_message_id.as_deref(),
                        view_once,
                    ),
                )
                .await?;
            in_flight.mark_committed();
            json_ok(&out)
        }
        .await;
        self.record_outcome("send_audio_message", start, Some(&target), true, res)
    }

    #[tool(
        description = "Create and send an interactive WhatsApp poll (2 to 12 options) to a person or group.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn send_poll(
        &self,
        Parameters(args): Parameters<SendPollArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.recipient.clone();
        let res = async {
            self.check_write(&args.recipient)?;
            self.check_chat_visible(&args.recipient).await?;
            let norm = normalize_recipient(&args.recipient).map_err(to_mcp_err)?;
            let count = args.selectable_count.unwrap_or(1);

            if self.security.confirm_send {
                let preview = format!("poll: {} ({})", args.question, args.options.join(" | "));
                let draft = self
                    .stage_draft(
                        "send_poll",
                        &norm,
                        &preview,
                        PendingSendAction::SendPoll {
                            recipient: args.recipient,
                            question: args.question,
                            options: args.options,
                            selectable_count: count,
                        },
                    )
                    .await;
                return json_ok(&draft);
            }

            let poll_payload = format!("{}|{}|{count}", args.question, args.options.join("|"));
            let in_flight = self
                .security
                .begin_outbound_mutation("send_poll", &args.recipient, &poll_payload)
                .map_err(to_mcp_err)?;
            let out = self
                .dispatch_outbound(
                    &args.recipient,
                    self.gateway
                        .send_poll(&args.recipient, &args.question, &args.options, count),
                )
                .await?;
            in_flight.mark_committed();
            json_ok(&out)
        }
        .await;
        self.record_outcome("send_poll", start, Some(&target), true, res)
    }
}

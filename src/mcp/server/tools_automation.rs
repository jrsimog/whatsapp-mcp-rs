//! Conversation intelligence, chat export, sticker, and call rejection tools.

mod helpers;

use std::time::Instant;

use rmcp::{
    ErrorData as McpError, handler::server::wrapper::Parameters, model::CallToolResult, tool,
    tool_router,
};

use super::args::{
    ChatAnalyticsArgs, ExportChatArgs, ListUnansweredChatsArgs, RejectCallArgs, SendStickerArgs,
};
use super::{WhatsAppMcpServer, json_ok, parse_opt_iso8601, to_mcp_err};
use crate::domain::jid::normalize_recipient;
use crate::domain::models::ChatExportResult;
use crate::domain::security::PendingSendAction;
use helpers::{canonical_export_format, render_export_transcript};

#[tool_router(router = automation_router, vis = "pub(super)")]
impl WhatsAppMcpServer {
    #[tool(
        description = "List active WhatsApp threads awaiting your reply, ranked by longest wait time.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn list_unanswered_chats(
        &self,
        Parameters(args): Parameters<ListUnansweredChatsArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let include_locked = self.locked_chats_unlocked().await;
        let res = async {
            let min_wait = args.min_wait_minutes.unwrap_or(0);
            let direct_only = args.direct_only.unwrap_or(false);
            let include_archived = args.include_archived.unwrap_or(false);
            let limit = args.limit.unwrap_or(20);
            let allowed_chats = self.security.allowed_chats.clone();
            let mut items = self
                .store
                .read_async(move |s| {
                    s.list_unanswered_chats(
                        min_wait,
                        direct_only,
                        include_archived,
                        limit,
                        allowed_chats.as_ref(),
                        include_locked,
                    )
                })
                .await
                .map_err(to_mcp_err)?;
            if self.security.scrub_inbound {
                for item in &mut items {
                    item.chat_name = item
                        .chat_name
                        .take()
                        .map(|n| self.sanitize_untrusted("chat_name", &n));
                    item.last_sender_name = item
                        .last_sender_name
                        .take()
                        .map(|n| self.sanitize_untrusted("sender_name", &n));
                    item.last_message = self.sanitize_untrusted("chat_preview", &item.last_message);
                }
            }
            json_ok(&items)
        }
        .await;
        self.record_outcome("list_unanswered_chats", start, None, false, res)
    }

    #[tool(
        description = "Compute local SQLite analytics for a chat: volume, reply latency, peak hours, and media breakdown.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn get_chat_analytics(
        &self,
        Parameters(args): Parameters<ChatAnalyticsArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.chat_jid.clone();
        let include_locked = self.locked_chats_unlocked().await;
        let res = async {
            self.check_chat_read(&args.chat_jid)?;
            let chat_jid = args.chat_jid;
            let days = args.days;
            let mut analytics = self
                .store
                .read_async(move |s| s.get_chat_analytics(&chat_jid, days, include_locked))
                .await
                .map_err(to_mcp_err)?;
            if self.security.scrub_inbound {
                analytics.chat_name = analytics
                    .chat_name
                    .take()
                    .map(|n| self.sanitize_untrusted("chat_name", &n));
                for p in &mut analytics.top_participants {
                    p.sender_name = p
                        .sender_name
                        .take()
                        .map(|n| self.sanitize_untrusted("sender_name", &n));
                }
            }
            json_ok(&analytics)
        }
        .await;
        self.record_outcome("get_chat_analytics", start, Some(&target), false, res)
    }

    #[tool(
        description = "Export chronological messages from a WhatsApp chat in markdown, jsonl, or txt format.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn export_chat(
        &self,
        Parameters(args): Parameters<ExportChatArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.chat_jid.clone();
        let include_locked = self.locked_chats_unlocked().await;
        let res = async {
            self.check_chat_read(&args.chat_jid)?;
            let after = parse_opt_iso8601(args.after.as_deref(), "after")?;
            let before = parse_opt_iso8601(args.before.as_deref(), "before")?;
            let canonical_fmt = canonical_export_format(args.format.as_deref())?;
            let chat_jid = args.chat_jid.clone();
            let max_messages = args.max_messages.unwrap_or(200);
            let (raw_name, raw_msgs, truncated) = self
                .store
                .read_async(move |s| {
                    s.export_chat_messages(&chat_jid, after, before, max_messages, include_locked)
                })
                .await
                .map_err(to_mcp_err)?;
            let chat_name = raw_name.map(|n| {
                if self.security.scrub_inbound {
                    self.sanitize_untrusted("chat_name", &n)
                } else {
                    n
                }
            });
            let msgs: Vec<_> = raw_msgs
                .into_iter()
                .map(|m| self.scrub_message(m))
                .collect();
            let transcript = render_export_transcript(
                &canonical_fmt,
                &args.chat_jid,
                chat_name.as_deref(),
                &msgs,
            );
            json_ok(&ChatExportResult {
                chat_jid: args.chat_jid,
                chat_name,
                format: canonical_fmt,
                message_count: msgs.len(),
                truncated,
                output_path: None,
                transcript: Some(transcript),
            })
        }
        .await;
        self.record_outcome("export_chat", start, Some(&target), false, res)
    }

    #[tool(
        description = "Send a static, animated, or audio WebP (.webp) sticker to a WhatsApp chat.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn send_sticker(
        &self,
        Parameters(args): Parameters<SendStickerArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.recipient.clone();
        let res = self.exec_send_sticker(args).await;
        self.record_outcome("send_sticker", start, Some(&target), true, res)
    }

    #[tool(
        description = "Reject an incoming WhatsApp voice or video call over pure-Rust VoIP signaling.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn reject_call(
        &self,
        Parameters(args): Parameters<RejectCallArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.caller_jid.clone();
        let res = async {
            self.check_write(&args.caller_jid)?;
            self.check_chat_visible(&args.caller_jid).await?;
            let out = self
                .gateway
                .reject_call(&args.call_id, &args.caller_jid)
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("reject_call", start, Some(&target), true, res)
    }
}

impl WhatsAppMcpServer {
    async fn exec_send_sticker(&self, args: SendStickerArgs) -> Result<CallToolResult, McpError> {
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
        let safe_audio = match args
            .audio_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw_aud) => Some(
                self.security
                    .check_send_file_allowed(raw_aud)
                    .map_err(to_mcp_err)?
                    .to_string_lossy()
                    .to_string(),
            ),
            None => None,
        };

        if self.security.confirm_send {
            let preview = match safe_audio.as_deref() {
                Some(aud) => format!("audio sticker: {safe_path} + {aud}"),
                None => format!("sticker: {safe_path}"),
            };
            let draft = self
                .stage_draft(
                    "send_sticker",
                    &norm,
                    &preview,
                    PendingSendAction::SendSticker {
                        recipient: args.recipient,
                        media_path: safe_path,
                        audio_path: safe_audio,
                        reply_to_message_id: args.reply_to_message_id,
                    },
                )
                .await;
            return json_ok(&draft);
        }

        let dedup_key = match safe_audio.as_deref() {
            Some(aud) => format!("{safe_path}|{aud}"),
            None => safe_path.clone(),
        };
        let in_flight = self
            .security
            .begin_outbound_mutation("send_sticker", &args.recipient, &dedup_key)
            .map_err(to_mcp_err)?;
        let out = self
            .dispatch_outbound_with_quote(
                &args.recipient,
                args.reply_to_message_id.as_deref(),
                self.gateway.send_sticker(
                    &args.recipient,
                    &safe_path,
                    safe_audio.as_deref(),
                    args.reply_to_message_id.as_deref(),
                ),
            )
            .await?;
        in_flight.mark_committed();
        json_ok(&out)
    }
}

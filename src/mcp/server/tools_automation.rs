//! Conversation intelligence, chat export, sticker/call actions, and durable scheduled outbox tools.

use std::time::Instant;

use chrono::{Duration, Utc};
use rmcp::{
    ErrorData as McpError, handler::server::wrapper::Parameters, model::CallToolResult, tool,
    tool_router,
};

use super::args::{
    CancelScheduledMessageArgs, ChatAnalyticsArgs, ExportChatArgs, ListScheduledMessagesArgs,
    ListUnansweredChatsArgs, OutboundKillSwitchArgs, RejectCallArgs, ScheduleMessageArgs,
    SendStickerArgs,
};
use super::{WhatsAppMcpServer, json_ok, parse_opt_iso8601, to_mcp_err};
use crate::domain::jid::normalize_recipient;
use crate::domain::models::ChatExportResult;
use crate::domain::security::PendingSendAction;
use crate::error::AppError;
use crate::storage::sqlite::EnqueueScheduledMessage;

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
        let res = (|| {
            let mut items = self
                .store
                .list_unanswered_chats(
                    args.min_wait_minutes.unwrap_or(0),
                    args.direct_only.unwrap_or(false),
                    args.include_archived.unwrap_or(false),
                    args.limit.unwrap_or(20),
                    self.security.allowed_chats.as_ref(),
                    include_locked,
                )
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
        })();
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
        let res = (|| {
            self.check_chat_read(&args.chat_jid)?;
            self.ensure_chat_visible(&args.chat_jid, include_locked)?;
            let mut analytics = self
                .store
                .get_chat_analytics(&args.chat_jid, args.days, include_locked)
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
        })();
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
        let res = (|| {
            self.check_chat_read(&args.chat_jid)?;
            self.ensure_chat_visible(&args.chat_jid, include_locked)?;
            let after = parse_opt_iso8601(args.after.as_deref(), "after")?;
            let before = parse_opt_iso8601(args.before.as_deref(), "before")?;
            let fmt = args
                .format
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("markdown")
                .to_ascii_lowercase();
            if !matches!(fmt.as_str(), "markdown" | "md" | "jsonl" | "txt" | "text") {
                return Err(McpError::invalid_params(
                    format!("unsupported export format '{fmt}': expected markdown, jsonl, or txt"),
                    None,
                ));
            }

            let (raw_name, raw_msgs, truncated) = self
                .store
                .export_chat_messages(
                    &args.chat_jid,
                    after,
                    before,
                    args.max_messages.unwrap_or(200),
                    include_locked,
                )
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
            let count = msgs.len();

            let canonical_fmt = match fmt.as_str() {
                "md" => "markdown",
                "text" => "txt",
                other => other,
            }
            .to_string();

            let mut out_buf = String::with_capacity(count.saturating_mul(96));
            match canonical_fmt.as_str() {
                "jsonl" => {
                    for m in &msgs {
                        if let Ok(line) = serde_json::to_string(m) {
                            out_buf.push_str(&line);
                            out_buf.push('\n');
                        }
                    }
                }
                "txt" => {
                    for m in &msgs {
                        let author = if m.is_from_me {
                            "Me"
                        } else {
                            m.sender_name.as_deref().unwrap_or(&m.sender)
                        };
                        out_buf.push_str(&format!(
                            "[{}] {}: {}\n",
                            m.timestamp.to_rfc3339(),
                            author,
                            m.content
                        ));
                    }
                }
                _ => {
                    let header = chat_name.as_deref().unwrap_or(&args.chat_jid);
                    out_buf.push_str(&format!("# WhatsApp Transcript: {header}\n\n"));
                    for m in &msgs {
                        let author = if m.is_from_me {
                            "Me"
                        } else {
                            m.sender_name.as_deref().unwrap_or(&m.sender)
                        };
                        out_buf.push_str(&format!(
                            "- **{}** (`{}`): {}\n",
                            author,
                            m.timestamp.format("%Y-%m-%d %H:%M:%S UTC"),
                            m.content
                        ));
                    }
                }
            }

            json_ok(&ChatExportResult {
                chat_jid: args.chat_jid,
                chat_name,
                format: canonical_fmt,
                message_count: count,
                truncated,
                output_path: None,
                transcript: Some(out_buf),
            })
        })();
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
            let safe_audio = match args
                .audio_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(raw_aud) => {
                    let canon_aud = self
                        .security
                        .check_send_file_allowed(raw_aud)
                        .map_err(to_mcp_err)?;
                    Some(canon_aud.to_string_lossy().to_string())
                }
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
                .dispatch_outbound(self.gateway.send_sticker(
                    &args.recipient,
                    &safe_path,
                    safe_audio.as_deref(),
                    args.reply_to_message_id.as_deref(),
                ))
                .await?;
            in_flight.mark_committed();
            json_ok(&out)
        }
        .await;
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
            self.security
                .check_write_allowed(None)
                .map_err(to_mcp_err)?;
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

    #[tool(
        description = "Schedule a persistent outbound WhatsApp text message in SQLite for future delivery by the daemon.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn schedule_message(
        &self,
        Parameters(args): Parameters<ScheduleMessageArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.recipient.clone();
        let res = async {
            self.check_write(&args.recipient)?;
            self.check_chat_visible(&args.recipient).await?;
            self.check_reply_quote(&args.recipient, args.reply_to_message_id.as_deref())
                .await?;
            if args.message.trim().is_empty() {
                return Err(McpError::invalid_params(
                    "message text must not be empty",
                    None,
                ));
            }
            let now = Utc::now();
            let send_at = if let Some(dt) = parse_opt_iso8601(args.send_at.as_deref(), "send_at")? {
                dt
            } else if let Some(delay) = args.delay_seconds {
                if delay == 0 || delay > 365 * 86_400 {
                    return Err(McpError::invalid_params(
                        "delay_seconds must be between 1 and 31536000",
                        None,
                    ));
                }
                now + Duration::seconds(delay as i64)
            } else {
                return Err(McpError::invalid_params(
                    "provide either 'send_at' (ISO-8601) or 'delay_seconds'",
                    None,
                ));
            };
            if send_at <= now {
                return Err(McpError::invalid_params(
                    "scheduled send_at must be in the future",
                    None,
                ));
            }

            let norm = normalize_recipient(&args.recipient).map_err(to_mcp_err)?;
            let mentions = args.mentions.unwrap_or_default();

            if self.security.confirm_send {
                let preview = format!("schedule @ {}: {}", send_at.to_rfc3339(), args.message);
                let draft = self
                    .stage_draft(
                        "schedule_message",
                        &norm,
                        &preview,
                        PendingSendAction::ScheduleText {
                            recipient: norm.clone(),
                            message: args.message,
                            send_at,
                            reply_to_message_id: args.reply_to_message_id,
                            mentions,
                        },
                    )
                    .await;
                return json_ok(&draft);
            }

            let include_locked = self.locked_chats_unlocked().await;
            let rec_name = self.store.resolve_display_name(&norm, include_locked);
            let row = self
                .store
                .enqueue_scheduled_message(EnqueueScheduledMessage {
                    recipient: &norm,
                    recipient_name: rec_name.as_deref(),
                    message: &args.message,
                    reply_to_message_id: args.reply_to_message_id.as_deref(),
                    mentions: &mentions,
                    send_at,
                })
                .map_err(to_mcp_err)?;
            json_ok(&self.scrub_scheduled_record(row))
        }
        .await;
        self.record_outcome("schedule_message", start, Some(&target), true, res)
    }

    #[tool(
        description = "List scheduled outbound WhatsApp messages stored in the local SQLite outbox.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn list_scheduled_messages(
        &self,
        Parameters(args): Parameters<ListScheduledMessagesArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let include_locked = self.locked_chats_unlocked().await;
        let res = (|| {
            let mut rows = self
                .store
                .list_scheduled_messages(args.status.as_deref(), args.limit.unwrap_or(25))
                .map_err(to_mcp_err)?;
            if !include_locked {
                rows.retain(|r| !self.store.is_chat_locked(&r.recipient).unwrap_or(false));
            }
            if self.security.allowed_chats.is_some() {
                rows.retain(|r| self.is_chat_allowed_resolved(&r.recipient));
            }
            let clean: Vec<_> = rows
                .into_iter()
                .map(|r| self.scrub_scheduled_record(r))
                .collect();
            json_ok(&clean)
        })();
        self.record_outcome("list_scheduled_messages", start, None, false, res)
    }

    #[tool(
        description = "Cancel a pending scheduled WhatsApp message by its outbox ID.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    pub async fn cancel_scheduled_message(
        &self,
        Parameters(args): Parameters<CancelScheduledMessageArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.id.clone();
        let include_locked = self.locked_chats_unlocked().await;
        let res = (|| {
            if self.security.read_only {
                return Err(McpError::invalid_params(
                    "operation rejected: whatsapp-mcp-rs is running in read-only mode",
                    None,
                ));
            }
            let trimmed_id = args.id.trim();
            if trimmed_id.is_empty() {
                return Err(McpError::invalid_params(
                    "scheduled message id must not be empty",
                    None,
                ));
            }
            let existing = self
                .store
                .get_scheduled_message(trimmed_id)
                .map_err(to_mcp_err)?
                .ok_or_else(|| {
                    to_mcp_err(AppError::NotFound(format!(
                        "scheduled message '{trimmed_id}' not found"
                    )))
                })?;
            if !include_locked
                && self
                    .store
                    .is_chat_locked(&existing.recipient)
                    .unwrap_or(false)
            {
                return Err(to_mcp_err(AppError::NotFound(format!(
                    "scheduled message '{trimmed_id}' not found"
                ))));
            }
            self.check_outbox_cancel(&existing.recipient)?;
            let row = self
                .store
                .cancel_scheduled_message(trimmed_id)
                .map_err(to_mcp_err)?;
            json_ok(&self.scrub_scheduled_record(row))
        })();
        self.record_outcome("cancel_scheduled_message", start, Some(&target), true, res)
    }

    #[tool(
        description = "Engage or clear the runtime outbound send kill-switch (pauses all WhatsApp writes and scheduled outbox sends immediately).",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn set_outbound_kill_switch(
        &self,
        Parameters(args): Parameters<OutboundKillSwitchArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let res = async {
            if self.security.read_only {
                return Err(McpError::invalid_params(
                    "operation rejected: whatsapp-mcp-rs is running in read-only mode",
                    None,
                ));
            }
            let local_status = self.security.set_kill_switch(args.enabled);
            let status = self
                .gateway
                .set_outbound_kill_switch(args.enabled)
                .await
                .unwrap_or(local_status);
            json_ok(&status)
        }
        .await;
        self.record_outcome("set_outbound_kill_switch", start, None, true, res)
    }
}

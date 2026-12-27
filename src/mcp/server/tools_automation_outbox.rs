//! Durable scheduled outbox and runtime outbound kill-switch MCP tools.

use std::time::Instant;

use chrono::{Duration, Utc};
use rmcp::{
    ErrorData as McpError, handler::server::wrapper::Parameters, model::CallToolResult, tool,
    tool_router,
};

use super::args::{
    CancelScheduledMessageArgs, ListScheduledMessagesArgs, OutboundKillSwitchArgs,
    ScheduleMessageArgs,
};
use super::{WhatsAppMcpServer, json_ok, parse_opt_iso8601, to_mcp_err};
use crate::domain::jid::normalize_recipient;
use crate::domain::models::ScheduledMessageRecord;
use crate::domain::security::PendingSendAction;
use crate::error::AppError;
use crate::storage::sqlite::EnqueueScheduledMessage;

fn resolve_schedule_send_at(
    send_at_raw: Option<&str>,
    delay_seconds: Option<u64>,
) -> Result<chrono::DateTime<Utc>, McpError> {
    let now = Utc::now();
    let send_at = if let Some(dt) = parse_opt_iso8601(send_at_raw, "send_at")? {
        dt
    } else if let Some(delay) = delay_seconds {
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
    Ok(send_at)
}

#[tool_router(router = automation_outbox_router, vis = "pub(super)")]
impl WhatsAppMcpServer {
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
            let send_at = resolve_schedule_send_at(args.send_at.as_deref(), args.delay_seconds)?;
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
        let res = async {
            let rows = self
                .list_visible_scheduled_messages(args.status.as_deref(), args.limit.unwrap_or(25))
                .await?;
            let clean: Vec<_> = rows
                .into_iter()
                .map(|r| self.scrub_scheduled_record(r))
                .collect();
            json_ok(&clean)
        }
        .await;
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
            self.reject_if_read_only()?;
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
                    .unwrap_or(true)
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
            self.reject_if_read_only()?;
            let status = match self.gateway.set_outbound_kill_switch(args.enabled).await {
                Ok(remote_status) => {
                    self.security.set_kill_switch(args.enabled);
                    remote_status
                }
                Err(AppError::Gateway(ref msg))
                    if msg == "set_outbound_kill_switch is not supported by this gateway" =>
                {
                    self.security.set_kill_switch(args.enabled)
                }
                Err(AppError::Validation(ref msg) | AppError::Protocol(ref msg))
                    if msg.contains("is not supported by this gateway") =>
                {
                    self.security.set_kill_switch(args.enabled)
                }
                Err(err) => return Err(to_mcp_err(err)),
            };
            json_ok(&status)
        }
        .await;
        self.record_outcome("set_outbound_kill_switch", start, None, true, res)
    }
}

impl WhatsAppMcpServer {
    pub(super) async fn list_visible_scheduled_messages(
        &self,
        status: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ScheduledMessageRecord>, McpError> {
        let include_locked = self.locked_chats_unlocked().await;
        self.store
            .list_scheduled_messages_filtered(
                status,
                limit,
                include_locked,
                self.security.allowed_chats.as_ref(),
            )
            .map_err(to_mcp_err)
    }
}

//! Calls, statuses, polls, and calendar event MCP tools.

use std::time::Instant;

use rmcp::{
    ErrorData as McpError, handler::server::wrapper::Parameters, model::CallToolResult, tool,
    tool_router,
};

use super::args::{
    CreateEventArgs, ListCallsArgs, ListStatusesArgs, PollResultsArgs, PostStatusArgs,
    RespondEventArgs, RevokeStatusArgs, VotePollArgs,
};
use super::{WhatsAppMcpServer, json_ok, parse_opt_iso8601, to_mcp_err};

#[tool_router(router = social_events_router, vis = "pub(super)")]
impl WhatsAppMcpServer {
    #[tool(
        description = "List recent incoming and missed WhatsApp calls persisted locally (excludes locked contacts unless unlocked).",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn list_calls(
        &self,
        Parameters(args): Parameters<ListCallsArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let include_locked = self.locked_chats_unlocked().await;
        let res = (|| {
            let mut calls = self
                .store
                .list_calls(
                    args.limit.unwrap_or(20),
                    args.page.unwrap_or(0),
                    args.missed_only.unwrap_or(false),
                    include_locked,
                )
                .map_err(to_mcp_err)?;
            if self.security.allowed_chats.is_some() {
                calls.retain(|c| {
                    self.is_chat_allowed_resolved(&c.caller_jid)
                        || c.group_jid
                            .as_deref()
                            .is_some_and(|g| self.is_chat_allowed_resolved(g))
                });
            }
            if self.security.scrub_inbound {
                for c in &mut calls {
                    c.caller_name = c
                        .caller_name
                        .take()
                        .map(|s| self.sanitize_untrusted("caller_name", &s));
                }
            }
            json_ok(&calls)
        })();
        self.record_outcome("list_calls", start, None, false, res)
    }

    #[tool(
        description = "List WhatsApp Status/Story updates from contacts, optionally filtered by sender or timestamp.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn list_statuses(
        &self,
        Parameters(args): Parameters<ListStatusesArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let include_locked = self.locked_chats_unlocked().await;
        let res = (|| {
            let after = parse_opt_iso8601(args.after.as_deref(), "after")?;
            let mut statuses = self
                .store
                .list_statuses(
                    args.sender.as_deref(),
                    after,
                    args.limit.unwrap_or(20),
                    args.page.unwrap_or(0),
                    include_locked,
                )
                .map_err(to_mcp_err)?;
            if self.security.allowed_chats.is_some() {
                statuses.retain(|s| self.is_chat_allowed_resolved(&s.sender));
            }
            if self.security.scrub_inbound {
                for s in &mut statuses {
                    s.content = self.sanitize_untrusted("status", &s.content);
                    s.sender_name = s
                        .sender_name
                        .take()
                        .map(|n| self.sanitize_untrusted("sender_name", &n));
                }
            }
            json_ok(&statuses)
        })();
        self.record_outcome("list_statuses", start, None, false, res)
    }

    #[tool(
        description = "Post a text, image, or video WhatsApp Status/Story update.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn post_status(
        &self,
        Parameters(args): Parameters<PostStatusArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let res = async {
            let recipients = args.recipients.unwrap_or_default();
            self.check_status_write_recipients(&recipients).await?;
            let target_refs: Vec<&str> = recipients.iter().map(String::as_str).collect();
            let out = if let Some(ref media_path) = args.media_path {
                let safe = self
                    .security
                    .check_send_file_allowed(media_path)
                    .map_err(to_mcp_err)?;
                let safe_path = safe.to_string_lossy().to_string();
                self.dispatch_outbound_targets(
                    &target_refs,
                    self.gateway.post_status_media(
                        &safe_path,
                        args.caption.as_deref(),
                        &recipients,
                    ),
                )
                .await?
            } else if let Some(ref text) = args.text {
                self.dispatch_outbound_targets(
                    &target_refs,
                    self.gateway
                        .post_status_text(text, args.background_argb, &recipients),
                )
                .await?
            } else {
                return Err(McpError::invalid_params(
                    "provide either `text` or `media_path` to post a status",
                    None,
                ));
            };
            json_ok(&out)
        }
        .await;
        self.record_outcome("post_status", start, Some("status@broadcast"), true, res)
    }

    #[tool(
        description = "Delete/revoke a previously posted WhatsApp Status/Story update.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn revoke_status(
        &self,
        Parameters(args): Parameters<RevokeStatusArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let res = async {
            let recipients = args.recipients.unwrap_or_default();
            self.check_status_write_recipients(&recipients).await?;
            let out = self
                .gateway
                .revoke_status(&args.message_id, &recipients)
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("revoke_status", start, Some("status@broadcast"), true, res)
    }

    #[tool(
        description = "Vote on a WhatsApp poll by message ID and option names.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn vote_poll(
        &self,
        Parameters(args): Parameters<VotePollArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.chat_jid.clone();
        let res = async {
            self.check_write(&args.chat_jid)?;
            self.check_chat_visible(&args.chat_jid).await?;
            let out = self
                .gateway
                .vote_poll(
                    &args.chat_jid,
                    &args.poll_message_id,
                    &args.selected_options,
                )
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("vote_poll", start, Some(&target), true, res)
    }

    #[tool(
        description = "Decrypt and aggregate votes for a stored WhatsApp poll.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn get_poll_results(
        &self,
        Parameters(args): Parameters<PollResultsArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.chat_jid.clone();
        let include_locked = self.locked_chats_unlocked().await;
        let res = async {
            self.check_chat_read(&args.chat_jid)?;
            self.ensure_chat_visible(&args.chat_jid, include_locked)?;
            let mut out = self
                .gateway
                .get_poll_results(&args.chat_jid, &args.poll_message_id)
                .await
                .map_err(to_mcp_err)?;
            if self.security.scrub_inbound {
                out.question = self.sanitize_untrusted("poll_question", &out.question);
                for opt in &mut out.options {
                    opt.name = self.sanitize_untrusted("poll_option", &opt.name);
                }
            }
            json_ok(&out)
        }
        .await;
        self.record_outcome("get_poll_results", start, Some(&target), false, res)
    }

    #[tool(
        description = "Create a WhatsApp calendar event in a chat or group.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn create_event(
        &self,
        Parameters(args): Parameters<CreateEventArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.chat_jid.clone();
        let res = async {
            self.check_write(&args.chat_jid)?;
            self.check_chat_visible(&args.chat_jid).await?;
            let out = self
                .gateway
                .create_event(
                    &args.chat_jid,
                    &args.name,
                    args.description.as_deref(),
                    args.start_time,
                    args.end_time,
                    args.join_link.as_deref(),
                    args.extra_guests_allowed,
                )
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("create_event", start, Some(&target), true, res)
    }

    #[tool(
        description = "Respond (RSVP going/not_going/maybe) to a WhatsApp event.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn respond_event(
        &self,
        Parameters(args): Parameters<RespondEventArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.chat_jid.clone();
        let res = async {
            self.check_write(&args.chat_jid)?;
            self.check_chat_visible(&args.chat_jid).await?;
            let out = self
                .gateway
                .respond_event(
                    &args.chat_jid,
                    &args.event_message_id,
                    &args.response,
                    args.extra_guest_count,
                )
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("respond_event", start, Some(&target), true, res)
    }
}

use std::time::Instant;

use rmcp::{
    ErrorData as McpError, handler::server::wrapper::Parameters, model::CallToolResult, tool,
    tool_router,
};

use super::args::{
    ArchiveChatArgs, ClearChatArgs, CreateEventArgs, DeleteChatArgs, DeleteMessageForMeArgs,
    ListCallsArgs, ListStatusesArgs, LockChatArgs, MarkChatAsReadArgs, MuteChatArgs, PinChatArgs,
    PollResultsArgs, PostStatusArgs, RespondEventArgs, RevokeStatusArgs, StarMessageArgs,
    VotePollArgs,
};
use super::{WhatsAppMcpServer, json_ok, parse_opt_iso8601, to_mcp_err};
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
                && (!args.locked || self.store.is_chat_locked(&args.chat_jid).unwrap_or(false))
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

    // --- Block 2B: Calls & Statuses ---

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
            self.security
                .check_outbound_rate_limit()
                .map_err(to_mcp_err)?;
            let out = if let Some(ref media_path) = args.media_path {
                let safe = self
                    .security
                    .check_send_file_allowed(media_path)
                    .map_err(to_mcp_err)?;
                self.gateway
                    .post_status_media(
                        &safe.to_string_lossy(),
                        args.caption.as_deref(),
                        &recipients,
                    )
                    .await
                    .map_err(to_mcp_err)?
            } else if let Some(ref text) = args.text {
                self.gateway
                    .post_status_text(text, args.background_argb, &recipients)
                    .await
                    .map_err(to_mcp_err)?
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

    // --- Block 2C: Polls & Events ---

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
            let out = self
                .gateway
                .get_poll_results(&args.chat_jid, &args.poll_message_id)
                .await
                .map_err(to_mcp_err)?;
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

    // --- Block 3: Opt-in `groups` toolset ---
}

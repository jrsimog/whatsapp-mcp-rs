//! VoIP call links, Business labels, Communities, Group governance, and Channel message tools.

use std::time::Instant;

use rmcp::{
    ErrorData as McpError, handler::server::wrapper::Parameters, model::CallToolResult, tool,
    tool_router,
};

use super::args::{
    CreateCallLinkArgs, HandleGroupRequestsArgs, JoinGroupInviteArgs, ManageCommunityArgs,
    ManageLabelArgs, NewsletterMessagesArgs, SetChatLabelsArgs, UpdateGroupSettingsArgs,
};
use super::{WhatsAppMcpServer, json_ok, to_mcp_err};

#[tool_router(router = governance_router, vis = "pub(super)")]
impl WhatsAppMcpServer {
    #[tool(
        description = "Create a reusable official WhatsApp voice or video call link.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn create_call_link(
        &self,
        Parameters(args): Parameters<CreateCallLinkArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let res = async {
            self.security
                .check_write_allowed(None)
                .map_err(to_mcp_err)?;
            let media = args.media.as_deref().unwrap_or("voice");
            let out = self
                .gateway
                .create_call_link(media)
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("create_call_link", start, None, true, res)
    }

    #[tool(
        description = "Update group governance settings: announce_only, locked_info, ephemeral_seconds, or membership_approval.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn update_group_settings(
        &self,
        Parameters(args): Parameters<UpdateGroupSettingsArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.group_jid.clone();
        let res = async {
            self.check_write(&args.group_jid)?;
            self.check_chat_visible(&args.group_jid).await?;
            let out = self
                .gateway
                .update_group_settings(
                    &args.group_jid,
                    args.announce_only,
                    args.locked_info,
                    args.ephemeral_seconds,
                    args.membership_approval,
                )
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("update_group_settings", start, Some(&target), true, res)
    }

    #[tool(
        description = "Approve or reject pending WhatsApp group membership requests.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn handle_group_membership_requests(
        &self,
        Parameters(args): Parameters<HandleGroupRequestsArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.group_jid.clone();
        let res = async {
            self.check_write(&args.group_jid)?;
            self.check_chat_visible(&args.group_jid).await?;
            let out = self
                .gateway
                .handle_group_membership_requests(&args.group_jid, &args.action, &args.participants)
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome(
            "handle_group_membership_requests",
            start,
            Some(&target),
            true,
            res,
        )
    }

    #[tool(
        description = "Preview or join a WhatsApp group using an invite code or chat.whatsapp.com link.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn join_group_by_invite(
        &self,
        Parameters(args): Parameters<JoinGroupInviteArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let preview_only = args.preview_only.unwrap_or(false);
        let res = async {
            if !preview_only {
                self.security
                    .check_write_allowed(None)
                    .map_err(to_mcp_err)?;
            }
            let preview = self
                .gateway
                .join_group_by_invite(&args.invite, true)
                .await
                .map_err(to_mcp_err)?;
            self.check_chat_visible(&preview.jid).await?;
            self.check_chat_read(&preview.jid)?;
            let mut out = if preview_only {
                preview
            } else {
                self.check_write(&preview.jid)?;
                self.gateway
                    .join_group_by_invite(&args.invite, false)
                    .await
                    .map_err(to_mcp_err)?
            };
            if self.security.scrub_inbound {
                out.subject = self.sanitize_untrusted("group_subject", &out.subject);
                out.description = out
                    .description
                    .take()
                    .map(|d| self.sanitize_untrusted("group_description", &d));
            }
            json_ok(&out)
        }
        .await;
        self.record_outcome("join_group_by_invite", start, None, !preview_only, res)
    }

    #[tool(
        description = "List participating WhatsApp Communities and their linked subgroups.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn list_communities(&self) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let include_locked = self.locked_chats_unlocked().await;
        let res = async {
            let mut list = self.gateway.list_communities().await.map_err(to_mcp_err)?;
            if !include_locked {
                list.retain(|c| !self.store.is_chat_locked(&c.jid).unwrap_or(true));
            }
            if self.security.allowed_chats.is_some() {
                list.retain(|c| self.is_chat_allowed_resolved(&c.jid));
            }
            for c in &mut list {
                if !include_locked {
                    c.subgroups
                        .retain(|s| !self.store.is_chat_locked(&s.jid).unwrap_or(true));
                }
                if self.security.allowed_chats.is_some() {
                    c.subgroups
                        .retain(|s| self.is_chat_allowed_resolved(&s.jid));
                }
            }
            if self.security.scrub_inbound {
                for c in &mut list {
                    c.name = self.sanitize_untrusted("community_name", &c.name);
                    c.description = c
                        .description
                        .take()
                        .map(|d| self.sanitize_untrusted("community_description", &d));
                    for sub in &mut c.subgroups {
                        sub.subject = self.sanitize_untrusted("group_subject", &sub.subject);
                    }
                }
            }
            json_ok(&list)
        }
        .await;
        self.record_outcome("list_communities", start, None, false, res)
    }

    #[tool(
        description = "Create or manage a WhatsApp Community (create, create_subgroup, link_subgroups, unlink_subgroups, deactivate).",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn manage_community(
        &self,
        Parameters(args): Parameters<ManageCommunityArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.community_jid.clone();
        let res = async {
            if let Some(ref cid) = args.community_jid {
                self.check_write(cid)?;
                self.check_chat_visible(cid).await?;
            } else {
                self.security
                    .check_write_allowed(None)
                    .map_err(to_mcp_err)?;
            }
            let subs = args.subgroup_jids.unwrap_or_default();
            let parts = args.participants.unwrap_or_default();
            for sub_jid in &subs {
                self.check_write(sub_jid)?;
                self.check_chat_visible(sub_jid).await?;
            }
            for part in &parts {
                self.check_write(part)?;
                self.check_chat_visible(part).await?;
            }
            let out = self
                .gateway
                .manage_community(
                    &args.action,
                    args.community_jid.as_deref(),
                    args.name.as_deref(),
                    args.description.as_deref(),
                    &subs,
                    &parts,
                    args.remove_orphan_members.unwrap_or(false),
                )
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("manage_community", start, target.as_deref(), true, res)
    }

    #[tool(
        description = "Read recent posts from a WhatsApp Channel / Newsletter with prompt-injection fencing.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn get_newsletter_messages(
        &self,
        Parameters(args): Parameters<NewsletterMessagesArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.newsletter_jid.clone();
        let res = async {
            self.check_chat_read(&args.newsletter_jid)?;
            self.check_chat_visible(&args.newsletter_jid).await?;
            let mut posts = self
                .gateway
                .get_newsletter_messages(
                    &args.newsletter_jid,
                    args.count.unwrap_or(20),
                    args.before_server_id,
                )
                .await
                .map_err(to_mcp_err)?;
            if self.security.scrub_inbound {
                for p in &mut posts {
                    p.content = self.sanitize_untrusted("newsletter_post", &p.content);
                }
            }
            json_ok(&posts)
        }
        .await;
        self.record_outcome("get_newsletter_messages", start, Some(&target), false, res)
    }

    #[tool(
        description = "List WhatsApp Business chat labels and their assigned conversations.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn list_labels(&self) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let include_locked = self.locked_chats_unlocked().await;
        let res = async {
            let mut snap = self.gateway.list_labels().await.map_err(to_mcp_err)?;
            for label in &mut snap.labels {
                if !include_locked {
                    label
                        .chat_jids
                        .retain(|j| !self.store.is_chat_locked(j).unwrap_or(true));
                }
                if self.security.allowed_chats.is_some() {
                    label.chat_jids.retain(|j| self.is_chat_allowed_resolved(j));
                }
                label.chat_count = label.chat_jids.len();
                if self.security.scrub_inbound {
                    label.name = self.sanitize_untrusted("label_name", &label.name);
                }
            }
            json_ok(&snap)
        }
        .await;
        self.record_outcome("list_labels", start, None, false, res)
    }

    #[tool(
        description = "Create, update, or delete a WhatsApp Business label definition.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn manage_label(
        &self,
        Parameters(args): Parameters<ManageLabelArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let res = async {
            self.security
                .check_write_allowed(None)
                .map_err(to_mcp_err)?;
            let out = self
                .gateway
                .manage_label(
                    &args.action,
                    args.label_id.as_deref(),
                    args.name.as_deref(),
                    args.color,
                )
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("manage_label", start, None, true, res)
    }

    #[tool(
        description = "Add or remove WhatsApp Business labels on a specific chat.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn set_chat_labels(
        &self,
        Parameters(args): Parameters<SetChatLabelsArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.chat_jid.clone();
        let res = async {
            self.check_write(&args.chat_jid)?;
            self.check_chat_visible(&args.chat_jid).await?;
            let out = self
                .gateway
                .set_chat_labels(&args.chat_jid, &args.action, &args.label_ids)
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("set_chat_labels", start, Some(&target), true, res)
    }
}

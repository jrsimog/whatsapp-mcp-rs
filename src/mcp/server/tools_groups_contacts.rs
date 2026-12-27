//! Group management and contact write MCP tools.

use std::time::Instant;

use rmcp::{
    ErrorData as McpError, handler::server::wrapper::Parameters, model::CallToolResult, tool,
    tool_router,
};

use super::args::{
    ContactJidArgs, CreateGroupArgs, GroupInviteLinkArgs, GroupJidArgs,
    ManageGroupParticipantsArgs, SaveContactArgs, UpdateGroupDescriptionArgs,
    UpdateGroupSubjectArgs,
};
use super::{WhatsAppMcpServer, json_ok, to_mcp_err};

#[tool_router(router = groups_contacts_router, vis = "pub(super)")]
impl WhatsAppMcpServer {
    #[tool(
        description = "Fetch full metadata, description, settings, and participant list for a WhatsApp group.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn get_group_info(
        &self,
        Parameters(args): Parameters<GroupJidArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.group_jid.clone();
        let include_locked = self.locked_chats_unlocked().await;
        let res = async {
            self.check_chat_read(&args.group_jid)?;
            self.ensure_chat_visible(&args.group_jid, include_locked)?;
            let mut out = self
                .gateway
                .get_group_info(&args.group_jid)
                .await
                .map_err(to_mcp_err)?;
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
        self.record_outcome("get_group_info", start, Some(&target), false, res)
    }

    #[tool(
        description = "Create a new WhatsApp group with a subject and initial participants.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn create_group(
        &self,
        Parameters(args): Parameters<CreateGroupArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let res = async {
            self.security
                .check_write_allowed(None)
                .map_err(to_mcp_err)?;
            for participant in &args.participants {
                self.check_write(participant)?;
                self.check_chat_visible(participant).await?;
            }
            let out = self
                .gateway
                .create_group(&args.subject, &args.participants)
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("create_group", start, None, true, res)
    }

    #[tool(
        description = "Update a WhatsApp group's subject/title.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn update_group_subject(
        &self,
        Parameters(args): Parameters<UpdateGroupSubjectArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.group_jid.clone();
        let res = async {
            self.check_write(&args.group_jid)?;
            self.check_chat_visible(&args.group_jid).await?;
            let out = self
                .gateway
                .update_group_subject(&args.group_jid, &args.subject)
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("update_group_subject", start, Some(&target), true, res)
    }

    #[tool(
        description = "Update or clear a WhatsApp group's description.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn update_group_description(
        &self,
        Parameters(args): Parameters<UpdateGroupDescriptionArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.group_jid.clone();
        let res = async {
            self.check_write(&args.group_jid)?;
            self.check_chat_visible(&args.group_jid).await?;
            let out = self
                .gateway
                .update_group_description(&args.group_jid, args.description.as_deref())
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("update_group_description", start, Some(&target), true, res)
    }

    #[tool(
        description = "Add, remove, promote, or demote participants in a WhatsApp group.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn manage_group_participants(
        &self,
        Parameters(args): Parameters<ManageGroupParticipantsArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.group_jid.clone();
        let res = async {
            self.check_write(&args.group_jid)?;
            self.check_chat_visible(&args.group_jid).await?;
            let out = self
                .gateway
                .manage_group_participants(&args.group_jid, &args.action, &args.participants)
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("manage_group_participants", start, Some(&target), true, res)
    }

    #[tool(
        description = "Get (or optionally reset) the invite link for a WhatsApp group.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn get_group_invite_link(
        &self,
        Parameters(args): Parameters<GroupInviteLinkArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.group_jid.clone();
        let reset = args.reset.unwrap_or(false);
        let res = async {
            if reset {
                self.check_write(&args.group_jid)?;
            } else {
                self.check_chat_read(&args.group_jid)?;
            }
            self.check_chat_visible(&args.group_jid).await?;
            let out = self
                .gateway
                .get_group_invite_link(&args.group_jid, reset)
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("get_group_invite_link", start, Some(&target), reset, res)
    }

    #[tool(
        description = "List pending membership approval requests for a WhatsApp group.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn get_group_membership_requests(
        &self,
        Parameters(args): Parameters<GroupJidArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.group_jid.clone();
        let res = async {
            self.check_chat_read(&args.group_jid)?;
            self.check_chat_visible(&args.group_jid).await?;
            let out = self
                .gateway
                .get_group_membership_requests(&args.group_jid)
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome(
            "get_group_membership_requests",
            start,
            Some(&target),
            false,
            res,
        )
    }

    #[tool(
        description = "Leave a WhatsApp group.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn leave_group(
        &self,
        Parameters(args): Parameters<GroupJidArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.group_jid.clone();
        let res = async {
            self.check_write(&args.group_jid)?;
            self.check_chat_visible(&args.group_jid).await?;
            let out = self
                .gateway
                .leave_group(&args.group_jid)
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("leave_group", start, Some(&target), true, res)
    }

    #[tool(
        description = "Save or update a contact in your WhatsApp address book.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn save_contact(
        &self,
        Parameters(args): Parameters<SaveContactArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.jid.clone();
        let res = async {
            self.check_write(&args.jid)?;
            self.check_chat_visible(&args.jid).await?;
            let out = self
                .gateway
                .save_contact(
                    &args.jid,
                    args.full_name.as_deref(),
                    args.first_name.as_deref(),
                )
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("save_contact", start, Some(&target), true, res)
    }

    #[tool(
        description = "Remove a contact from your WhatsApp address book.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn remove_contact(
        &self,
        Parameters(args): Parameters<ContactJidArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.jid.clone();
        let res = async {
            self.check_write(&args.jid)?;
            self.check_chat_visible(&args.jid).await?;
            let out = self
                .gateway
                .remove_contact(&args.jid)
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("remove_contact", start, Some(&target), true, res)
    }
}

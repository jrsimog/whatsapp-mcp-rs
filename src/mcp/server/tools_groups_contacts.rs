use std::time::Instant;

use rmcp::{
    ErrorData as McpError, handler::server::wrapper::Parameters, model::CallToolResult, tool,
    tool_router,
};

use super::args::{
    ApplyUpdateArgs, BusinessListArgs, BusinessOrderArgs, CheckNumbersArgs, CheckUpdateArgs,
    ContactJidArgs, CreateGroupArgs, GroupInviteLinkArgs, GroupJidArgs,
    ManageGroupParticipantsArgs, ManageNewsletterArgs, ProfilePictureArgs, RelinkSessionArgs,
    SaveContactArgs, SetContactBlockedArgs, UpdateGroupDescriptionArgs, UpdateGroupSubjectArgs,
    UpdateProfileArgs,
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

    // --- Block 3: Opt-in `contacts` toolset ---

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
            self.security
                .check_write_allowed(None)
                .map_err(to_mcp_err)?;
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
            self.security
                .check_write_allowed(None)
                .map_err(to_mcp_err)?;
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

    #[tool(
        description = "List contacts you have blocked on WhatsApp.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn list_blocked_contacts(&self) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let res = async {
            let out = self
                .gateway
                .list_blocked_contacts()
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("list_blocked_contacts", start, None, false, res)
    }

    #[tool(
        description = "Block or unblock a contact in your own WhatsApp blocklist.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn set_contact_blocked(
        &self,
        Parameters(args): Parameters<SetContactBlockedArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.jid.clone();
        let res = async {
            self.security
                .check_write_allowed(None)
                .map_err(to_mcp_err)?;
            let out = self
                .gateway
                .set_contact_blocked(&args.jid, args.blocked)
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("set_contact_blocked", start, Some(&target), true, res)
    }

    #[tool(
        description = "Look up the profile picture URL for a WhatsApp contact or group.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn get_profile_picture(
        &self,
        Parameters(args): Parameters<ProfilePictureArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.jid.clone();
        let include_locked = self.locked_chats_unlocked().await;
        let res = async {
            self.check_chat_read(&args.jid)?;
            self.ensure_chat_visible(&args.jid, include_locked)?;
            let out = self
                .gateway
                .get_profile_picture(&args.jid, args.full_resolution.unwrap_or(false))
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("get_profile_picture", start, Some(&target), false, res)
    }

    #[tool(
        description = "Update your own WhatsApp display push name and/or About status text.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn update_profile(
        &self,
        Parameters(args): Parameters<UpdateProfileArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let res = async {
            self.security
                .check_write_allowed(None)
                .map_err(to_mcp_err)?;
            let out = self
                .gateway
                .update_profile(args.push_name.as_deref(), args.status_text.as_deref())
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("update_profile", start, None, true, res)
    }

    #[tool(
        description = "List WhatsApp Channels / Newsletters you are subscribed to.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn list_newsletters(&self) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let include_locked = self.locked_chats_unlocked().await;
        let res = async {
            let mut out = self.gateway.list_newsletters().await.map_err(to_mcp_err)?;
            if !include_locked {
                out.retain(|n| !self.store.is_chat_locked(&n.jid).unwrap_or(false));
            }
            if self.security.allowed_chats.is_some() {
                out.retain(|n| self.is_chat_allowed_resolved(&n.jid));
            }
            if self.security.scrub_inbound {
                for n in &mut out {
                    n.name = self.sanitize_untrusted("newsletter_name", &n.name);
                    n.description = n
                        .description
                        .take()
                        .map(|d| self.sanitize_untrusted("newsletter_description", &d));
                }
            }
            json_ok(&out)
        }
        .await;
        self.record_outcome("list_newsletters", start, None, false, res)
    }

    #[tool(
        description = "Join, leave, mute, or unmute a WhatsApp Channel / Newsletter.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn manage_newsletter(
        &self,
        Parameters(args): Parameters<ManageNewsletterArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.newsletter_jid.clone();
        let res = async {
            self.security
                .check_write_allowed(None)
                .map_err(to_mcp_err)?;
            self.check_chat_read(&args.newsletter_jid)?;
            self.check_chat_visible(&args.newsletter_jid).await?;
            let out = self
                .gateway
                .manage_newsletter(&args.newsletter_jid, &args.action)
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("manage_newsletter", start, Some(&target), true, res)
    }

    // --- Block 3: Opt-in `business` toolset ---

    #[tool(
        description = "Fetch products from a WhatsApp Business account catalog.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn get_business_catalog(
        &self,
        Parameters(args): Parameters<BusinessListArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.jid.clone();
        let res = async {
            let out = self
                .gateway
                .get_business_catalog(&args.jid, args.limit.unwrap_or(20), args.after.as_deref())
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("get_business_catalog", start, Some(&target), false, res)
    }

    #[tool(
        description = "Fetch product collections from a WhatsApp Business account.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn get_business_collections(
        &self,
        Parameters(args): Parameters<BusinessListArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.jid.clone();
        let res = async {
            let out = self
                .gateway
                .get_business_collections(
                    &args.jid,
                    args.limit.unwrap_or(20),
                    args.after.as_deref(),
                )
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("get_business_collections", start, Some(&target), false, res)
    }

    #[tool(
        description = "Fetch details of a WhatsApp Business order by order ID and token.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn get_business_order(
        &self,
        Parameters(args): Parameters<BusinessOrderArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.jid.clone();
        let res = async {
            let out = self
                .gateway
                .get_business_order(&args.jid, &args.order_id, &args.token)
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("get_business_order", start, Some(&target), false, res)
    }

    #[tool(
        description = "Check whether 1 to 50 phone numbers or JIDs are registered on WhatsApp (IsOnWhatsApp) and sync any discovered LID mappings.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn check_numbers(
        &self,
        Parameters(args): Parameters<CheckNumbersArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let res = async {
            let out = self
                .gateway
                .check_numbers(&args.phones)
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("check_numbers", start, None, false, res)
    }

    #[tool(
        description = "Trigger an in-process WhatsApp session relink (clears only session.db* while preserving messages.db and FTS5, then opens the local QR pairing window).",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    pub async fn relink_session(
        &self,
        Parameters(args): Parameters<RelinkSessionArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let res = async {
            let wait_seconds = args.wait_seconds.unwrap_or(15).min(180);
            let open_browser = args.open_browser.unwrap_or(true);
            let out = self
                .gateway
                .trigger_relink(wait_seconds, open_browser)
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("relink_session", start, None, false, res)
    }

    #[tool(
        description = "Check whether a newer whatsapp-mcp-rs release is available or already downloaded, SHA-256 verified, and staged in background. Never restarts automatically; reports restart_pending when ready.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn check_update(
        &self,
        Parameters(args): Parameters<CheckUpdateArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let res = async {
            let background = args.background.unwrap_or(true);
            let out = self
                .gateway
                .check_update(background)
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("check_update", start, None, false, res)
    }

    #[tool(
        description = "Apply a previously downloaded and SHA-256 verified staged update and trigger graceful restart. ONLY pass confirm_restart=true when the user explicitly requests the restart; otherwise the current version continues running undisturbed.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    pub async fn apply_update(
        &self,
        Parameters(args): Parameters<ApplyUpdateArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let res = async {
            let confirm_restart = args.confirm_restart.unwrap_or(false);
            let out = self
                .gateway
                .apply_update(confirm_restart)
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("apply_update", start, None, false, res)
    }
}

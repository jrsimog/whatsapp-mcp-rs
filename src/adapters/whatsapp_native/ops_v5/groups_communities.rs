//! Group governance, invite joining, and WhatsApp Community operations.

use chrono::Utc;
use tracing::warn;
use whatsapp_rust::features::{CreateCommunityOptions, JoinGroupResult, MembershipApprovalMode};
use whatsapp_rust::prelude::{Client, Jid};
use whatsapp_rust::wacore::iq::groups::GroupDescription;

use super::NativeWhatsAppAdapter;
use crate::domain::models::{
    ActionResult, CommunitySubgroupInfo, CommunitySummary, GroupInviteOutcome,
};
use crate::error::{AppError, AppResult};
use crate::storage::sqlite::UpsertChat;

impl NativeWhatsAppAdapter {
    /// Updates group governance settings: announcement mode, locked metadata, disappearing timer, and join approval.
    pub(in crate::adapters::whatsapp_native) async fn impl_update_group_settings(
        &self,
        group_jid: &str,
        announce_only: Option<bool>,
        locked_info: Option<bool>,
        ephemeral_seconds: Option<u32>,
        membership_approval: Option<bool>,
    ) -> AppResult<ActionResult> {
        if announce_only.is_none()
            && locked_info.is_none()
            && ephemeral_seconds.is_none()
            && membership_approval.is_none()
        {
            return Err(AppError::Validation(
                "provide at least one group setting to update".to_string(),
            ));
        }
        let client = self.active_client()?;
        let (norm, jid) = self.parse_jid(group_jid)?;
        let mut applied = Vec::new();

        if let Some(announce) = announce_only {
            client
                .groups()
                .set_announce(jid.clone(), announce)
                .await
                .map_err(|e| AppError::Gateway(format!("failed setting announce mode: {e}")))?;
            applied.push(format!("announce_only={announce}"));
        }
        if let Some(locked) = locked_info {
            client
                .groups()
                .set_locked(jid.clone(), locked)
                .await
                .map_err(|e| AppError::Gateway(format!("failed setting locked mode: {e}")))?;
            applied.push(format!("locked_info={locked}"));
        }
        if let Some(seconds) = ephemeral_seconds {
            client
                .groups()
                .set_ephemeral(jid.clone(), seconds)
                .await
                .map_err(|e| AppError::Gateway(format!("failed setting ephemeral timer: {e}")))?;
            applied.push(format!("ephemeral_seconds={seconds}"));
        }
        if let Some(approval) = membership_approval {
            let mode = if approval {
                MembershipApprovalMode::On
            } else {
                MembershipApprovalMode::Off
            };
            client
                .groups()
                .set_membership_approval(jid, mode)
                .await
                .map_err(|e| {
                    AppError::Gateway(format!("failed setting membership approval: {e}"))
                })?;
            applied.push(format!("membership_approval={approval}"));
        }

        Ok(ActionResult {
            success: true,
            message: format!("Updated settings on {norm}: {}", applied.join(", ")),
            id: Some(norm),
        })
    }

    /// Approves or rejects pending group membership requests.
    pub(in crate::adapters::whatsapp_native) async fn impl_handle_group_membership_requests(
        &self,
        group_jid: &str,
        action: &str,
        participants: &[String],
    ) -> AppResult<ActionResult> {
        if participants.is_empty() {
            return Err(AppError::Validation(
                "participants must contain at least one requester JID".to_string(),
            ));
        }
        let client = self.active_client()?;
        let (norm, jid) = self.parse_jid(group_jid)?;
        let parsed = self.parse_jid_list(participants)?;
        let responses = match action.trim().to_ascii_lowercase().as_str() {
            "approve" | "accept" => client
                .groups()
                .approve_membership_requests(jid, &parsed)
                .await
                .map_err(|e| {
                    AppError::Gateway(format!("failed approving membership requests: {e}"))
                })?,
            "reject" | "decline" | "deny" => client
                .groups()
                .reject_membership_requests(jid, &parsed)
                .await
                .map_err(|e| {
                    AppError::Gateway(format!("failed rejecting membership requests: {e}"))
                })?,
            other => {
                return Err(AppError::Validation(format!(
                    "unsupported membership request action '{other}': expected approve or reject"
                )));
            }
        };
        let ok_count = responses.iter().filter(|r| r.is_ok()).count();
        Ok(ActionResult {
            success: ok_count > 0,
            message: format!(
                "Processed '{action}' for {ok_count}/{} membership request(s) in {norm}",
                parsed.len()
            ),
            id: Some(norm),
        })
    }

    /// Previews or joins a WhatsApp group using an invite link or invite code.
    pub(in crate::adapters::whatsapp_native) async fn impl_join_group_by_invite(
        &self,
        invite: &str,
        preview_only: bool,
    ) -> AppResult<GroupInviteOutcome> {
        let trimmed = invite.trim();
        if trimmed.is_empty() {
            return Err(AppError::Validation(
                "invite code or URL must not be empty".to_string(),
            ));
        }
        let client = self.active_client()?;
        if preview_only {
            let meta = client
                .groups()
                .get_invite_info(trimmed)
                .await
                .map_err(|e| AppError::Gateway(format!("failed previewing invite: {e}")))?;
            return Ok(GroupInviteOutcome {
                jid: meta.id.to_string(),
                subject: meta.subject.unwrap_or_default(),
                description: meta.description,
                participant_count: meta.participants.len(),
                joined: false,
            });
        }

        let preview_meta = client.groups().get_invite_info(trimmed).await.ok();
        let joined = client
            .groups()
            .join_with_invite_code(trimmed)
            .await
            .map_err(|e| AppError::Gateway(format!("failed joining group invite: {e}")))?;
        let (gid_str, is_joined) = match joined {
            JoinGroupResult::Joined(gid) => {
                let gstr = gid.to_string();
                if let Err(err) = self.store.upsert_chat(UpsertChat {
                    jid: &gstr,
                    name: preview_meta.as_ref().and_then(|m| m.subject.as_deref()),
                    last_message_time: Some(Utc::now()),
                }) {
                    warn!(%err, group_jid = %gstr, "failed upserting joined group chat");
                }
                (gstr, true)
            }
            JoinGroupResult::PendingApproval(gid) => (gid.to_string(), false),
        };
        Ok(GroupInviteOutcome {
            jid: gid_str,
            subject: preview_meta
                .as_ref()
                .and_then(|m| m.subject.clone())
                .unwrap_or_default(),
            description: preview_meta.as_ref().and_then(|m| m.description.clone()),
            participant_count: preview_meta
                .as_ref()
                .map(|m| m.participants.len())
                .unwrap_or(0),
            joined: is_joined,
        })
    }

    /// Lists participating WhatsApp Communities and their linked subgroups.
    pub(in crate::adapters::whatsapp_native) async fn impl_list_communities(
        &self,
    ) -> AppResult<Vec<CommunitySummary>> {
        let client = self.active_client()?;
        let map = client
            .community()
            .fetch_participating_metadata()
            .await
            .map_err(|e| AppError::Gateway(format!("failed fetching communities: {e}")))?;

        let mut out = Vec::with_capacity(map.len());
        for (jid, meta) in map {
            let subgroups = match client.community().get_subgroups(&jid).await {
                Ok(subs) => subs
                    .into_iter()
                    .map(|s| CommunitySubgroupInfo {
                        jid: s.id.to_string(),
                        subject: s.subject,
                        is_default_announcement_group: s.is_default_sub_group,
                        is_general_chat: s.is_general_chat,
                        participant_count: s.participant_count,
                    })
                    .collect(),
                Err(_) => Vec::new(),
            };
            out.push(CommunitySummary {
                jid: jid.to_string(),
                name: meta.subject.unwrap_or_default(),
                description: meta.description,
                subgroups,
            });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    /// Creates or manages a WhatsApp Community (`create`, `create_subgroup`, `link_subgroups`, `unlink_subgroups`, `deactivate`).
    #[allow(clippy::too_many_arguments)]
    pub(in crate::adapters::whatsapp_native) async fn impl_manage_community(
        &self,
        action: &str,
        community_jid: Option<&str>,
        name: Option<&str>,
        description: Option<&str>,
        subgroup_jids: &[String],
        participants: &[String],
        remove_orphan_members: bool,
    ) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        match action.trim().to_ascii_lowercase().as_str() {
            "create" => self.community_create(&client, name, description).await,
            "create_subgroup" => {
                self.community_create_subgroup(&client, community_jid, name, participants)
                    .await
            }
            "link_subgroups" | "link" => {
                self.community_link_subgroups(&client, community_jid, subgroup_jids)
                    .await
            }
            "unlink_subgroups" | "unlink" => {
                self.community_unlink_subgroups(
                    &client,
                    community_jid,
                    subgroup_jids,
                    remove_orphan_members,
                )
                .await
            }
            "deactivate" | "delete" => self.community_deactivate(&client, community_jid).await,
            other => Err(AppError::Validation(format!(
                "unsupported community action '{other}': expected create, create_subgroup, link_subgroups, unlink_subgroups, or deactivate"
            ))),
        }
    }

    async fn community_create(
        &self,
        client: &Client,
        name: Option<&str>,
        description: Option<&str>,
    ) -> AppResult<ActionResult> {
        let clean_name = require_non_empty(name, "name is required to create a community")?;
        let mut opts = CreateCommunityOptions::new(clean_name)
            .map_err(|e| AppError::Validation(format!("invalid community name: {e}")))?;
        if let Some(desc) = description.map(str::trim).filter(|s| !s.is_empty()) {
            let gd = GroupDescription::new(desc)
                .map_err(|e| AppError::Validation(format!("invalid community description: {e}")))?;
            opts = opts.with_description(gd);
        }
        let created = client
            .community()
            .create(opts)
            .await
            .map_err(|e| AppError::Gateway(format!("failed creating community: {e}")))?;
        let cid = created.metadata.id.to_string();
        if let Err(err) = self.store.upsert_chat(UpsertChat {
            jid: &cid,
            name: Some(clean_name),
            last_message_time: Some(Utc::now()),
        }) {
            warn!(%err, community_jid = %cid, "failed upserting created community chat");
        }
        Ok(ActionResult {
            success: true,
            message: format!("Created community '{clean_name}' ({cid})"),
            id: Some(cid),
        })
    }

    async fn community_create_subgroup(
        &self,
        client: &Client,
        community_jid: Option<&str>,
        name: Option<&str>,
        participants: &[String],
    ) -> AppResult<ActionResult> {
        let parent_raw = require_non_empty(
            community_jid,
            "community_jid is required for create_subgroup",
        )?;
        let clean_name = require_non_empty(name, "name is required for create_subgroup")?;
        let (_, parent_jid) = self.parse_jid(parent_raw)?;
        let parsed_parts = self.parse_jid_list(participants)?;
        let created = client
            .community()
            .create_subgroup(clean_name, &parsed_parts, parent_jid)
            .await
            .map_err(|e| AppError::Gateway(format!("failed creating subgroup: {e}")))?;
        let sid = created.metadata.id.to_string();
        Ok(ActionResult {
            success: true,
            message: format!("Created subgroup '{clean_name}' ({sid})"),
            id: Some(sid),
        })
    }

    async fn community_link_subgroups(
        &self,
        client: &Client,
        community_jid: Option<&str>,
        subgroup_jids: &[String],
    ) -> AppResult<ActionResult> {
        let parent_raw = require_non_empty(
            community_jid,
            "community_jid is required for link_subgroups",
        )?;
        if subgroup_jids.is_empty() {
            return Err(AppError::Validation(
                "subgroup_jids must not be empty".to_string(),
            ));
        }
        let (norm, parent_jid) = self.parse_jid(parent_raw)?;
        let subs = self.parse_jid_list(subgroup_jids)?;
        let res = client
            .community()
            .link_subgroups(parent_jid, &subs)
            .await
            .map_err(|e| AppError::Gateway(format!("failed linking subgroups: {e}")))?;
        Ok(ActionResult {
            success: !res.linked_jids.is_empty(),
            message: format!(
                "Linked {} subgroup(s) to {norm} ({} failed)",
                res.linked_jids.len(),
                res.failed_groups.len()
            ),
            id: Some(norm),
        })
    }

    async fn community_unlink_subgroups(
        &self,
        client: &Client,
        community_jid: Option<&str>,
        subgroup_jids: &[String],
        remove_orphan_members: bool,
    ) -> AppResult<ActionResult> {
        let parent_raw = require_non_empty(
            community_jid,
            "community_jid is required for unlink_subgroups",
        )?;
        if subgroup_jids.is_empty() {
            return Err(AppError::Validation(
                "subgroup_jids must not be empty".to_string(),
            ));
        }
        let (norm, parent_jid) = self.parse_jid(parent_raw)?;
        let subs = self.parse_jid_list(subgroup_jids)?;
        let res = client
            .community()
            .unlink_subgroups(parent_jid, &subs, remove_orphan_members)
            .await
            .map_err(|e| AppError::Gateway(format!("failed unlinking subgroups: {e}")))?;
        Ok(ActionResult {
            success: !res.unlinked_jids.is_empty(),
            message: format!(
                "Unlinked {} subgroup(s) from {norm} ({} failed)",
                res.unlinked_jids.len(),
                res.failed_groups.len()
            ),
            id: Some(norm),
        })
    }

    async fn community_deactivate(
        &self,
        client: &Client,
        community_jid: Option<&str>,
    ) -> AppResult<ActionResult> {
        let parent_raw =
            require_non_empty(community_jid, "community_jid is required for deactivate")?;
        let (norm, parent_jid) = self.parse_jid(parent_raw)?;
        client
            .community()
            .deactivate(parent_jid)
            .await
            .map_err(|e| AppError::Gateway(format!("failed deactivating community: {e}")))?;
        Ok(ActionResult {
            success: true,
            message: format!("Deactivated community {norm}"),
            id: Some(norm),
        })
    }

    fn parse_jid_list(&self, raw_jids: &[String]) -> AppResult<Vec<Jid>> {
        let mut parsed = Vec::with_capacity(raw_jids.len());
        for raw in raw_jids {
            parsed.push(self.parse_jid(raw)?.1);
        }
        Ok(parsed)
    }
}

fn require_non_empty<'a>(value: Option<&'a str>, msg: &str) -> AppResult<&'a str> {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::Validation(msg.to_string()))
}

//! Native `whatsapp-rust 0.9` implementations for VoIP call control, Business labels,
//! Communities, Group governance, and Channel message inspection.

use std::collections::HashMap;

use chrono::Utc;
use whatsapp_rust::features::{
    ChatLabel, ChatLabelsSyncState, CreateCommunityOptions, JoinGroupResult, MembershipApprovalMode,
};
use whatsapp_rust::prelude::Jid;
use whatsapp_rust::wacore::iq::groups::GroupDescription;
use whatsapp_rust::wacore::types::group_call::CallLinkMedia;
use whatsapp_rust::wacore::types::message::EditAttribute;

use super::NativeWhatsAppAdapter;
use super::events::ts_to_opt;
use super::extractor::{ExtractedEvent, extract_message_payload};
use crate::domain::models::{
    ActionResult, CallLinkInfo, CallRecord, ChatLabelsSnapshot, CommunitySubgroupInfo,
    CommunitySummary, GroupInviteOutcome, LabelInfo, NewsletterMessageSummary,
};
use crate::error::{AppError, AppResult};
use crate::storage::sqlite::UpsertChat;

impl NativeWhatsAppAdapter {
    /// Rejects an active incoming call over pure-Rust `voip-control` signaling.
    pub(super) async fn impl_reject_call(
        &self,
        call_id: &str,
        caller_jid: &str,
    ) -> AppResult<ActionResult> {
        let trimmed_id = call_id.trim();
        if trimmed_id.is_empty() {
            return Err(AppError::Validation(
                "call_id must not be empty".to_string(),
            ));
        }
        let client = self.active_client()?;
        let (norm_caller, parsed_caller) = self.parse_jid(caller_jid)?;
        let cached = {
            let mut guard = self.active_calls.write().unwrap_or_else(|e| e.into_inner());
            guard.remove(trimmed_id)
        };
        let (peer, creator) = cached.unwrap_or_else(|| (parsed_caller.clone(), parsed_caller));

        client
            .voip()
            .reject_call(trimmed_id, &peer, &creator)
            .await
            .map_err(|e| AppError::Gateway(format!("failed rejecting call '{trimmed_id}': {e}")))?;

        let _ = self.store.upsert_call(&CallRecord {
            call_id: trimmed_id.to_string(),
            caller_jid: norm_caller.clone(),
            caller_name: None,
            group_jid: None,
            is_video: false,
            is_group: false,
            status: "rejected".to_string(),
            timestamp: Utc::now(),
        });

        Ok(ActionResult {
            success: true,
            message: format!("Rejected incoming call {trimmed_id} from {norm_caller}"),
            id: Some(trimmed_id.to_string()),
        })
    }

    /// Creates a reusable official WhatsApp voice or video call link.
    pub(super) async fn impl_create_call_link(&self, media: &str) -> AppResult<CallLinkInfo> {
        let link_media = match media.trim().to_ascii_lowercase().as_str() {
            "audio" | "voice" | "" => CallLinkMedia::Audio,
            "video" => CallLinkMedia::Video,
            other => {
                return Err(AppError::Validation(format!(
                    "unsupported call link media '{other}': expected voice, audio, or video"
                )));
            }
        };
        let client = self.active_client()?;
        let created = client
            .voip()
            .create_call_link(link_media)
            .await
            .map_err(|e| AppError::Gateway(format!("failed creating call link: {e}")))?;
        let segment = created.media.url_segment();
        let url = format!("https://call.whatsapp.com/{segment}/{}", created.token);
        Ok(CallLinkInfo {
            token: created.token,
            media: segment.to_string(),
            url,
        })
    }

    /// Reads custom Business labels and chat-to-label memberships, rebuilding app-state if uninitialized.
    pub(super) async fn impl_list_labels(&self) -> AppResult<ChatLabelsSnapshot> {
        let client = self.active_client()?;
        let mut view = client
            .labels()
            .view()
            .await
            .map_err(|e| AppError::Gateway(format!("failed reading chat labels: {e}")))?;
        if matches!(view.sync_state, ChatLabelsSyncState::Uninitialized)
            && let Ok(rebuilt) = client.labels().rebuild().await
        {
            view = rebuilt.view;
        }
        let synced = matches!(view.sync_state, ChatLabelsSyncState::Synced { .. });
        let mut by_label: HashMap<String, Vec<String>> = HashMap::new();
        for m in view.memberships {
            by_label
                .entry(m.label_id)
                .or_default()
                .push(m.chat_jid.to_string());
        }
        let labels = view
            .labels
            .into_iter()
            .map(|l| {
                let mut chat_jids = by_label.remove(&l.id).unwrap_or_default();
                chat_jids.sort();
                let chat_count = chat_jids.len();
                LabelInfo {
                    id: l.id,
                    name: l.name,
                    color: l.color,
                    predefined_id: l.predefined_id,
                    chat_count,
                    chat_jids,
                }
            })
            .collect();
        Ok(ChatLabelsSnapshot { synced, labels })
    }

    /// Creates, updates, or deletes a custom Business label definition.
    pub(super) async fn impl_manage_label(
        &self,
        action: &str,
        label_id: Option<&str>,
        name: Option<&str>,
        color: Option<i32>,
    ) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        match action.trim().to_ascii_lowercase().as_str() {
            "create" | "update" | "upsert" => {
                let clean_name =
                    name.map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            AppError::Validation(
                                "label name is required for create/update".to_string(),
                            )
                        })?;
                let resolved_id = match label_id.map(str::trim).filter(|s| !s.is_empty()) {
                    Some(id) => id.to_string(),
                    None => {
                        let view = client.labels().view_all().await.map_err(|e| {
                            AppError::Gateway(format!("failed reading labels: {e}"))
                        })?;
                        let max_num = view
                            .labels
                            .iter()
                            .filter_map(|l| l.id.parse::<u32>().ok())
                            .max()
                            .unwrap_or(0);
                        max_num.saturating_add(1).to_string()
                    }
                };
                let mut def = ChatLabel::new(resolved_id.clone(), clean_name.to_string());
                def.color = Some(color.unwrap_or(0));
                def.is_active = Some(true);
                client
                    .labels()
                    .write_label(&def)
                    .await
                    .map_err(|e| AppError::Gateway(format!("failed writing label: {e}")))?;
                Ok(ActionResult {
                    success: true,
                    message: format!("Saved label '{clean_name}' (id={resolved_id})"),
                    id: Some(resolved_id),
                })
            }
            "delete" | "remove" => {
                let id = label_id
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        AppError::Validation("label_id is required for delete".to_string())
                    })?;
                client
                    .labels()
                    .delete_label(id)
                    .await
                    .map_err(|e| AppError::Gateway(format!("failed deleting label '{id}': {e}")))?;
                Ok(ActionResult {
                    success: true,
                    message: format!("Deleted label {id}"),
                    id: Some(id.to_string()),
                })
            }
            other => Err(AppError::Validation(format!(
                "unsupported label action '{other}': expected create, update, or delete"
            ))),
        }
    }

    /// Assigns or removes one or more Business labels on a specific chat.
    pub(super) async fn impl_set_chat_labels(
        &self,
        chat_jid: &str,
        action: &str,
        label_ids: &[String],
    ) -> AppResult<ActionResult> {
        if label_ids.is_empty() {
            return Err(AppError::Validation(
                "label_ids must contain at least one label ID".to_string(),
            ));
        }
        let client = self.active_client()?;
        let (norm, parsed_jid) = self.parse_jid(chat_jid)?;
        let add = match action.trim().to_ascii_lowercase().as_str() {
            "add" | "assign" => true,
            "remove" | "unassign" => false,
            other => {
                return Err(AppError::Validation(format!(
                    "unsupported set_chat_labels action '{other}': expected add or remove"
                )));
            }
        };
        for raw_id in label_ids {
            let clean_id = raw_id.trim();
            if clean_id.is_empty() {
                continue;
            }
            if add {
                client
                    .labels()
                    .add_chat_label(clean_id, &parsed_jid)
                    .await
                    .map_err(|e| {
                        AppError::Gateway(format!("failed adding label '{clean_id}': {e}"))
                    })?;
            } else {
                client
                    .labels()
                    .remove_chat_label(clean_id, &parsed_jid)
                    .await
                    .map_err(|e| {
                        AppError::Gateway(format!("failed removing label '{clean_id}': {e}"))
                    })?;
            }
        }
        Ok(ActionResult {
            success: true,
            message: format!(
                "{} {} label(s) on {norm}",
                if add { "Added" } else { "Removed" },
                label_ids.len()
            ),
            id: Some(norm),
        })
    }

    /// Updates group governance settings: announcement mode, locked metadata, disappearing timer, and join approval.
    pub(super) async fn impl_update_group_settings(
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
    pub(super) async fn impl_handle_group_membership_requests(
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
        let mut parsed = Vec::with_capacity(participants.len());
        for raw in participants {
            parsed.push(self.parse_jid(raw)?.1);
        }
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
    pub(super) async fn impl_join_group_by_invite(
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
                let _ = self.store.upsert_chat(UpsertChat {
                    jid: &gstr,
                    name: preview_meta.as_ref().and_then(|m| m.subject.as_deref()),
                    last_message_time: Some(Utc::now()),
                });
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
    pub(super) async fn impl_list_communities(&self) -> AppResult<Vec<CommunitySummary>> {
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
    pub(super) async fn impl_manage_community(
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
            "create" => {
                let clean_name =
                    name.map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            AppError::Validation(
                                "name is required to create a community".to_string(),
                            )
                        })?;
                let mut opts = CreateCommunityOptions::new(clean_name)
                    .map_err(|e| AppError::Validation(format!("invalid community name: {e}")))?;
                if let Some(desc) = description.map(str::trim).filter(|s| !s.is_empty()) {
                    let gd = GroupDescription::new(desc).map_err(|e| {
                        AppError::Validation(format!("invalid community description: {e}"))
                    })?;
                    opts = opts.with_description(gd);
                }
                let created =
                    client.community().create(opts).await.map_err(|e| {
                        AppError::Gateway(format!("failed creating community: {e}"))
                    })?;
                let cid = created.metadata.id.to_string();
                let _ = self.store.upsert_chat(UpsertChat {
                    jid: &cid,
                    name: Some(clean_name),
                    last_message_time: Some(Utc::now()),
                });
                Ok(ActionResult {
                    success: true,
                    message: format!("Created community '{clean_name}' ({cid})"),
                    id: Some(cid),
                })
            }
            "create_subgroup" => {
                let parent_raw = community_jid
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        AppError::Validation(
                            "community_jid is required for create_subgroup".to_string(),
                        )
                    })?;
                let clean_name =
                    name.map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            AppError::Validation("name is required for create_subgroup".to_string())
                        })?;
                let (_, parent_jid) = self.parse_jid(parent_raw)?;
                let mut parsed_parts: Vec<Jid> = Vec::with_capacity(participants.len());
                for p in participants {
                    parsed_parts.push(self.parse_jid(p)?.1);
                }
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
            "link_subgroups" | "link" => {
                let parent_raw = community_jid
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        AppError::Validation(
                            "community_jid is required for link_subgroups".to_string(),
                        )
                    })?;
                if subgroup_jids.is_empty() {
                    return Err(AppError::Validation(
                        "subgroup_jids must not be empty".to_string(),
                    ));
                }
                let (norm, parent_jid) = self.parse_jid(parent_raw)?;
                let mut subs = Vec::with_capacity(subgroup_jids.len());
                for s in subgroup_jids {
                    subs.push(self.parse_jid(s)?.1);
                }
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
            "unlink_subgroups" | "unlink" => {
                let parent_raw = community_jid
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        AppError::Validation(
                            "community_jid is required for unlink_subgroups".to_string(),
                        )
                    })?;
                if subgroup_jids.is_empty() {
                    return Err(AppError::Validation(
                        "subgroup_jids must not be empty".to_string(),
                    ));
                }
                let (norm, parent_jid) = self.parse_jid(parent_raw)?;
                let mut subs = Vec::with_capacity(subgroup_jids.len());
                for s in subgroup_jids {
                    subs.push(self.parse_jid(s)?.1);
                }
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
            "deactivate" | "delete" => {
                let parent_raw = community_jid
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        AppError::Validation("community_jid is required for deactivate".to_string())
                    })?;
                let (norm, parent_jid) = self.parse_jid(parent_raw)?;
                client
                    .community()
                    .deactivate(parent_jid)
                    .await
                    .map_err(|e| {
                        AppError::Gateway(format!("failed deactivating community: {e}"))
                    })?;
                Ok(ActionResult {
                    success: true,
                    message: format!("Deactivated community {norm}"),
                    id: Some(norm),
                })
            }
            other => Err(AppError::Validation(format!(
                "unsupported community action '{other}': expected create, create_subgroup, link_subgroups, unlink_subgroups, or deactivate"
            ))),
        }
    }

    /// Reads recent posts from a WhatsApp Channel / Newsletter.
    pub(super) async fn impl_get_newsletter_messages(
        &self,
        newsletter_jid: &str,
        count: u32,
        before_server_id: Option<u64>,
    ) -> AppResult<Vec<NewsletterMessageSummary>> {
        let client = self.active_client()?;
        let (norm, jid) = self.parse_jid(newsletter_jid)?;
        if !norm.ends_with("@newsletter") {
            return Err(AppError::Validation(format!(
                "expected a @newsletter JID, got '{norm}'"
            )));
        }
        let clamped = count.clamp(1, 50);
        let posts = client
            .newsletter()
            .get_messages(jid, clamped, before_server_id)
            .await
            .map_err(|e| AppError::Gateway(format!("failed fetching newsletter messages: {e}")))?;

        let mut out = Vec::with_capacity(posts.len());
        for p in posts {
            let content = match p.message.as_ref().map(extract_message_payload) {
                Some(ExtractedEvent::Message(f)) => f.content,
                _ => String::new(),
            };
            let reaction_counts: Vec<(String, u64)> =
                p.reactions.into_iter().map(|r| (r.code, r.count)).collect();
            let ts = ts_to_opt(p.timestamp as i64).unwrap_or_else(Utc::now);
            let _ = matches!(p.edit, EditAttribute::AdminEdit);
            out.push(NewsletterMessageSummary {
                server_id: p.server_id,
                message_id: p.message_id.map(|id| id.to_string()),
                timestamp: ts,
                message_type: format!("{:?}", p.message_type).to_ascii_lowercase(),
                content,
                reaction_counts,
            });
        }
        Ok(out)
    }
}

//! Group administration operations for [`NativeWhatsAppAdapter`].

use chrono::Utc;
use tracing::warn;
use whatsapp_rust::features::PreviousDescription;
use whatsapp_rust::wacore::iq::groups::{
    GroupCreateOptions, GroupDescription, GroupParticipantOptions, GroupSubject, ParticipantType,
};

use super::NativeWhatsAppAdapter;
use super::events::ts_to_opt;
use crate::domain::models::{
    ActionResult, GroupDetails, GroupMembershipRequestInfo, GroupParticipantInfo,
};
use crate::error::{AppError, AppResult};
use crate::storage::sqlite::UpsertChat;

impl NativeWhatsAppAdapter {
    pub(super) async fn impl_get_group_info(&self, group_jid: &str) -> AppResult<GroupDetails> {
        let client = self.active_client()?;
        let (norm, jid) = self.parse_jid(group_jid)?;
        let meta = client
            .groups()
            .fetch_metadata(&jid)
            .await
            .map_err(|e| AppError::Gateway(format!("failed fetching group metadata: {e}")))?;
        let participants: Vec<GroupParticipantInfo> = meta
            .participants
            .into_iter()
            .map(|p| GroupParticipantInfo {
                jid: p.jid.to_string(),
                phone_number: p.phone_number.map(|n| n.to_string()),
                is_admin: matches!(
                    p.participant_type,
                    ParticipantType::Admin | ParticipantType::SuperAdmin
                ),
                is_super_admin: matches!(p.participant_type, ParticipantType::SuperAdmin),
            })
            .collect();
        Ok(GroupDetails {
            jid: norm,
            subject: meta.subject.unwrap_or_default(),
            description: meta.description,
            participant_count: participants.len(),
            participants,
            is_locked: meta.is_locked,
            is_announce: meta.is_announcement,
            ephemeral_expiration: meta.ephemeral.and_then(|e| e.expiration).unwrap_or(0),
        })
    }

    pub(super) async fn impl_create_group(
        &self,
        subject: &str,
        participants: &[String],
    ) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let mut opts_parts = Vec::with_capacity(participants.len());
        for raw in participants {
            let (_, jid) = self.parse_jid(raw)?;
            opts_parts.push(GroupParticipantOptions::new(jid));
        }
        let options = GroupCreateOptions::builder()
            .subject(subject.trim())
            .participants(opts_parts)
            .build();
        let created = client
            .groups()
            .create_group(options)
            .await
            .map_err(|e| AppError::Gateway(format!("failed creating group: {e}")))?;
        let gid = created.metadata.id.to_string();
        if let Err(err) = self.store.upsert_chat(UpsertChat {
            jid: &gid,
            name: Some(subject.trim()),
            last_message_time: Some(Utc::now()),
        }) {
            warn!(jid = %gid, %err, "failed persisting created group chat");
        }
        Ok(ActionResult {
            success: true,
            message: format!("Created group '{}' ({gid})", subject.trim()),
            id: Some(gid),
        })
    }

    pub(super) async fn impl_update_group_subject(
        &self,
        group_jid: &str,
        subject: &str,
    ) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let (norm, jid) = self.parse_jid(group_jid)?;
        let subj = GroupSubject::new(subject.trim())
            .map_err(|e| AppError::Validation(format!("invalid group subject: {e}")))?;
        client
            .groups()
            .set_subject(jid, subj)
            .await
            .map_err(|e| AppError::Gateway(format!("failed updating group subject: {e}")))?;
        if let Err(err) = self.store.upsert_chat(UpsertChat {
            jid: &norm,
            name: Some(subject.trim()),
            last_message_time: None,
        }) {
            warn!(jid = %norm, %err, "failed persisting updated group subject");
        }
        Ok(ActionResult {
            success: true,
            message: format!("Updated subject for group {norm}"),
            id: Some(norm),
        })
    }

    pub(super) async fn impl_update_group_description(
        &self,
        group_jid: &str,
        description: Option<&str>,
    ) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let (norm, jid) = self.parse_jid(group_jid)?;
        let desc = match description.map(str::trim).filter(|s| !s.is_empty()) {
            Some(d) => Some(
                GroupDescription::new(d)
                    .map_err(|e| AppError::Validation(format!("invalid group description: {e}")))?,
            ),
            None => None,
        };
        client
            .groups()
            .set_description(jid, desc, PreviousDescription::Resolve)
            .await
            .map_err(|e| AppError::Gateway(format!("failed updating group description: {e}")))?;
        Ok(ActionResult {
            success: true,
            message: format!("Updated description for group {norm}"),
            id: Some(norm),
        })
    }

    pub(super) async fn impl_manage_group_participants(
        &self,
        group_jid: &str,
        action: &str,
        participants: &[String],
    ) -> AppResult<ActionResult> {
        if participants.is_empty() {
            return Err(AppError::Validation(
                "participants must not be empty".to_string(),
            ));
        }
        let client = self.active_client()?;
        let (norm, jid) = self.parse_jid(group_jid)?;
        let mut parsed = Vec::with_capacity(participants.len());
        for raw in participants {
            parsed.push(self.parse_jid(raw)?.1);
        }
        match action.trim().to_ascii_lowercase().as_str() {
            "add" => {
                client
                    .groups()
                    .add_participants(jid, &parsed)
                    .await
                    .map_err(|e| AppError::Gateway(format!("failed adding participants: {e}")))?;
            }
            "remove" => {
                client
                    .groups()
                    .remove_participants(jid, &parsed)
                    .await
                    .map_err(|e| AppError::Gateway(format!("failed removing participants: {e}")))?;
            }
            "promote" => {
                client
                    .groups()
                    .promote_participants(jid, &parsed)
                    .await
                    .map_err(|e| {
                        AppError::Gateway(format!("failed promoting participants: {e}"))
                    })?;
            }
            "demote" => {
                client
                    .groups()
                    .demote_participants(jid, &parsed)
                    .await
                    .map_err(|e| AppError::Gateway(format!("failed demoting participants: {e}")))?;
            }
            other => {
                return Err(AppError::Validation(format!(
                    "unsupported group participant action '{other}': expected add, remove, promote, or demote"
                )));
            }
        }
        Ok(ActionResult {
            success: true,
            message: format!(
                "Executed '{action}' for {} participant(s) in {norm}",
                parsed.len()
            ),
            id: Some(norm),
        })
    }

    pub(super) async fn impl_get_group_invite_link(
        &self,
        group_jid: &str,
        reset: bool,
    ) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let (_, jid) = self.parse_jid(group_jid)?;
        let link = client
            .groups()
            .get_invite_link(jid, reset)
            .await
            .map_err(|e| AppError::Gateway(format!("failed getting invite link: {e}")))?;
        Ok(ActionResult {
            success: true,
            message: link.clone(),
            id: Some(link),
        })
    }

    pub(super) async fn impl_get_group_membership_requests(
        &self,
        group_jid: &str,
    ) -> AppResult<Vec<GroupMembershipRequestInfo>> {
        let client = self.active_client()?;
        let (_, jid) = self.parse_jid(group_jid)?;
        let reqs = client
            .groups()
            .get_membership_requests(jid)
            .await
            .map_err(|e| AppError::Gateway(format!("failed fetching membership requests: {e}")))?;
        Ok(reqs
            .into_iter()
            .map(|r| GroupMembershipRequestInfo {
                jid: r.jid.to_string(),
                timestamp: r
                    .request_time
                    .and_then(|s| ts_to_opt(s as i64))
                    .unwrap_or_else(Utc::now),
            })
            .collect())
    }

    pub(super) async fn impl_leave_group(&self, group_jid: &str) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let (norm, jid) = self.parse_jid(group_jid)?;
        client
            .groups()
            .leave(jid)
            .await
            .map_err(|e| AppError::Gateway(format!("failed leaving group: {e}")))?;
        Ok(ActionResult {
            success: true,
            message: format!("Left group {norm}"),
            id: Some(norm),
        })
    }
}

//! Relink, updater, VoIP, label, community, newsletter, and kill-switch HTTP gateway calls.

use super::{HttpWhatsAppGateway, interactive_wait_timeout};
use crate::domain::models::{
    ActionResult, CallLinkInfo, ChatLabelsSnapshot, CommunitySummary, GroupInviteOutcome,
    NewsletterMessageSummary, OutboundSafetyStatus, PresenceInfo, RelinkStatus,
};
use crate::domain::presence::PresenceWaitSecs;
use crate::domain::updater::{UpdateApplyResult, UpdateStatus};
use crate::error::AppResult;

impl HttpWhatsAppGateway {
    pub(super) async fn impl_trigger_relink(
        &self,
        wait_seconds: u64,
        open_browser: bool,
    ) -> AppResult<RelinkStatus> {
        self.post_json_with_timeout(
            "/api/auth/relink",
            &serde_json::json!({
                "wait_seconds": wait_seconds,
                "open_browser": open_browser,
            }),
            interactive_wait_timeout(wait_seconds),
        )
        .await
    }

    pub(super) async fn impl_check_update(&self, background: bool) -> AppResult<UpdateStatus> {
        self.post_json(
            "/api/update/check",
            &serde_json::json!({ "background": background }),
        )
        .await
    }

    pub(super) async fn impl_apply_update(
        &self,
        confirm_restart: bool,
    ) -> AppResult<UpdateApplyResult> {
        self.post_json(
            "/api/update/apply",
            &serde_json::json!({ "confirm_restart": confirm_restart }),
        )
        .await
    }

    pub(super) async fn impl_reject_call(
        &self,
        call_id: &str,
        caller_jid: &str,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/call/reject",
            &serde_json::json!({ "call_id": call_id, "caller_jid": caller_jid }),
        )
        .await
    }

    pub(super) async fn impl_create_call_link(&self, media: &str) -> AppResult<CallLinkInfo> {
        self.post_json("/api/call/link", &serde_json::json!({ "media": media }))
            .await
    }

    pub(super) async fn impl_list_labels(&self) -> AppResult<ChatLabelsSnapshot> {
        self.get_json("/api/labels").await
    }

    pub(super) async fn impl_manage_label(
        &self,
        action: &str,
        label_id: Option<&str>,
        name: Option<&str>,
        color: Option<i32>,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/label/manage",
            &serde_json::json!({
                "action": action,
                "label_id": label_id,
                "name": name,
                "color": color,
            }),
        )
        .await
    }

    pub(super) async fn impl_set_chat_labels(
        &self,
        chat_jid: &str,
        action: &str,
        label_ids: &[String],
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/chat/labels",
            &serde_json::json!({
                "chat_jid": chat_jid,
                "action": action,
                "label_ids": label_ids,
            }),
        )
        .await
    }

    pub(super) async fn impl_update_group_settings(
        &self,
        group_jid: &str,
        announce_only: Option<bool>,
        locked_info: Option<bool>,
        ephemeral_seconds: Option<u32>,
        membership_approval: Option<bool>,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/group/settings",
            &serde_json::json!({
                "group_jid": group_jid,
                "announce_only": announce_only,
                "locked_info": locked_info,
                "ephemeral_seconds": ephemeral_seconds,
                "membership_approval": membership_approval,
            }),
        )
        .await
    }

    pub(super) async fn impl_handle_group_membership_requests(
        &self,
        group_jid: &str,
        action: &str,
        participants: &[String],
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/group/requests/handle",
            &serde_json::json!({
                "group_jid": group_jid,
                "action": action,
                "participants": participants,
            }),
        )
        .await
    }

    pub(super) async fn impl_join_group_by_invite(
        &self,
        invite: &str,
        preview_only: bool,
    ) -> AppResult<GroupInviteOutcome> {
        self.post_json(
            "/api/group/join",
            &serde_json::json!({
                "invite": invite,
                "preview_only": preview_only,
            }),
        )
        .await
    }

    pub(super) async fn impl_list_communities(&self) -> AppResult<Vec<CommunitySummary>> {
        self.get_json("/api/communities").await
    }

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
        self.post_json(
            "/api/community/manage",
            &serde_json::json!({
                "action": action,
                "community_jid": community_jid,
                "name": name,
                "description": description,
                "subgroup_jids": subgroup_jids,
                "participants": participants,
                "remove_orphan_members": remove_orphan_members,
            }),
        )
        .await
    }

    pub(super) async fn impl_get_newsletter_messages(
        &self,
        newsletter_jid: &str,
        count: u32,
        before_server_id: Option<u64>,
    ) -> AppResult<Vec<NewsletterMessageSummary>> {
        self.post_json(
            "/api/newsletter/messages",
            &serde_json::json!({
                "newsletter_jid": newsletter_jid,
                "count": count,
                "before_server_id": before_server_id,
            }),
        )
        .await
    }

    pub(super) async fn impl_check_presence(
        &self,
        jid: &str,
        wait_secs: PresenceWaitSecs,
    ) -> AppResult<PresenceInfo> {
        self.post_json(
            "/api/presence",
            &serde_json::json!({
                "jid": jid,
                "wait_seconds": wait_secs.as_secs(),
            }),
        )
        .await
    }

    pub(super) async fn impl_set_outbound_kill_switch(
        &self,
        enabled: bool,
    ) -> AppResult<OutboundSafetyStatus> {
        self.post_json(
            "/api/security/kill-switch",
            &serde_json::json!({ "enabled": enabled }),
        )
        .await
    }
}

//! Group, contact, profile, newsletter, and business catalog HTTP gateway calls.

use super::HttpWhatsAppGateway;
use crate::domain::models::{
    ActionResult, BlockedContactInfo, BusinessPayload, GroupDetails, GroupInfo,
    GroupMembershipRequestInfo, NewsletterSummary, NumberCheckResult, ProfilePictureInfo,
};
use crate::error::AppResult;

impl HttpWhatsAppGateway {
    pub(super) async fn impl_list_groups(&self) -> AppResult<Vec<GroupInfo>> {
        self.get_json("/api/groups").await
    }

    pub(super) async fn impl_get_group_info(&self, group_jid: &str) -> AppResult<GroupDetails> {
        self.post_json(
            "/api/group/info",
            &serde_json::json!({ "group_jid": group_jid }),
        )
        .await
    }

    pub(super) async fn impl_create_group(
        &self,
        subject: &str,
        participants: &[String],
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/group/create",
            &serde_json::json!({ "subject": subject, "participants": participants }),
        )
        .await
    }

    pub(super) async fn impl_update_group_subject(
        &self,
        group_jid: &str,
        subject: &str,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/group/subject",
            &serde_json::json!({ "group_jid": group_jid, "subject": subject }),
        )
        .await
    }

    pub(super) async fn impl_update_group_description(
        &self,
        group_jid: &str,
        description: Option<&str>,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/group/description",
            &serde_json::json!({ "group_jid": group_jid, "description": description }),
        )
        .await
    }

    pub(super) async fn impl_manage_group_participants(
        &self,
        group_jid: &str,
        action: &str,
        participants: &[String],
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/group/participants",
            &serde_json::json!({
                "group_jid": group_jid,
                "action": action,
                "participants": participants
            }),
        )
        .await
    }

    pub(super) async fn impl_get_group_invite_link(
        &self,
        group_jid: &str,
        reset: bool,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/group/invite-link",
            &serde_json::json!({ "group_jid": group_jid, "reset": reset }),
        )
        .await
    }

    pub(super) async fn impl_get_group_membership_requests(
        &self,
        group_jid: &str,
    ) -> AppResult<Vec<GroupMembershipRequestInfo>> {
        self.post_json(
            "/api/group/requests",
            &serde_json::json!({ "group_jid": group_jid }),
        )
        .await
    }

    pub(super) async fn impl_leave_group(&self, group_jid: &str) -> AppResult<ActionResult> {
        self.post_json(
            "/api/group/leave",
            &serde_json::json!({ "group_jid": group_jid }),
        )
        .await
    }

    pub(super) async fn impl_save_contact(
        &self,
        jid: &str,
        full_name: Option<&str>,
        first_name: Option<&str>,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/contact/save",
            &serde_json::json!({ "jid": jid, "full_name": full_name, "first_name": first_name }),
        )
        .await
    }

    pub(super) async fn impl_remove_contact(&self, jid: &str) -> AppResult<ActionResult> {
        self.post_json("/api/contact/remove", &serde_json::json!({ "jid": jid }))
            .await
    }

    pub(super) async fn impl_list_blocked_contacts(&self) -> AppResult<Vec<BlockedContactInfo>> {
        self.get_json("/api/contacts/blocked").await
    }

    pub(super) async fn impl_set_contact_blocked(
        &self,
        jid: &str,
        blocked: bool,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/contact/block",
            &serde_json::json!({ "jid": jid, "blocked": blocked }),
        )
        .await
    }

    pub(super) async fn impl_get_profile_picture(
        &self,
        jid: &str,
        full_resolution: bool,
    ) -> AppResult<ProfilePictureInfo> {
        self.post_json(
            "/api/profile/picture",
            &serde_json::json!({ "jid": jid, "full_resolution": full_resolution }),
        )
        .await
    }

    pub(super) async fn impl_update_profile(
        &self,
        push_name: Option<&str>,
        status_text: Option<&str>,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/profile/update",
            &serde_json::json!({ "push_name": push_name, "status_text": status_text }),
        )
        .await
    }

    pub(super) async fn impl_list_newsletters(&self) -> AppResult<Vec<NewsletterSummary>> {
        self.get_json("/api/newsletters").await
    }

    pub(super) async fn impl_manage_newsletter(
        &self,
        newsletter_jid: &str,
        action: &str,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/newsletter/manage",
            &serde_json::json!({ "newsletter_jid": newsletter_jid, "action": action }),
        )
        .await
    }

    pub(super) async fn impl_get_business_catalog(
        &self,
        jid: &str,
        limit: u32,
        after: Option<&str>,
    ) -> AppResult<BusinessPayload> {
        self.post_json(
            "/api/business/catalog",
            &serde_json::json!({ "jid": jid, "limit": limit, "after": after }),
        )
        .await
    }

    pub(super) async fn impl_get_business_collections(
        &self,
        jid: &str,
        limit: u32,
        after: Option<&str>,
    ) -> AppResult<BusinessPayload> {
        self.post_json(
            "/api/business/collections",
            &serde_json::json!({ "jid": jid, "limit": limit, "after": after }),
        )
        .await
    }

    pub(super) async fn impl_get_business_order(
        &self,
        jid: &str,
        order_id: &str,
        token: &str,
    ) -> AppResult<BusinessPayload> {
        self.post_json(
            "/api/business/order",
            &serde_json::json!({ "jid": jid, "order_id": order_id, "token": token }),
        )
        .await
    }

    pub(super) async fn impl_check_numbers(
        &self,
        phones: &[String],
    ) -> AppResult<Vec<NumberCheckResult>> {
        self.post_json(
            "/api/contacts/check-numbers",
            &serde_json::json!({ "phones": phones }),
        )
        .await
    }
}

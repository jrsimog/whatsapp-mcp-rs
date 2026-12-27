use async_trait::async_trait;

use crate::domain::models::{
    ActionResult, BlockedContactInfo, BusinessPayload, CallLinkInfo, ChatLabelsSnapshot,
    CommunitySummary, DownloadResult, GroupDetails, GroupInfo, GroupInviteOutcome,
    GroupMembershipRequestInfo, HealthResponse, LockedChatsStatus, NewsletterMessageSummary,
    NewsletterSummary, NumberCheckResult, OutboundSafetyStatus, PollResults, PresenceInfo,
    ProfilePictureInfo, RelinkStatus, SendResult,
};
use crate::domain::presence::PresenceWaitSecs;
use crate::domain::telemetry::UsageSummary;
use crate::domain::updater::{UpdateApplyResult, UpdateStatus};
use crate::error::{AppError, AppResult};

fn not_impl<T>(op: &str) -> AppResult<T> {
    Err(AppError::Gateway(format!("{op} not implemented")))
}

fn unsupported<T>(op: &str) -> AppResult<T> {
    Err(AppError::Gateway(format!(
        "{op} is not supported by this gateway"
    )))
}

/// Port isolating the WhatsApp transport/protocol engine (`whatsapp-rust`, HTTP bridge, or mocks).
#[async_trait]
pub trait WhatsAppGateway: Send + Sync {
    async fn health(&self) -> AppResult<HealthResponse>;
    async fn usage_stats(&self, window_hours: u64) -> AppResult<UsageSummary>;
    async fn send_text(
        &self,
        recipient: &str,
        message: &str,
        reply_to_message_id: Option<&str>,
        mentions: &[String],
        typing_seconds: u8,
    ) -> AppResult<SendResult>;
    async fn send_file(
        &self,
        recipient: &str,
        media_path: &str,
        caption: Option<&str>,
    ) -> AppResult<SendResult>;
    async fn send_file_with_reply(
        &self,
        r: &str,
        p: &str,
        c: Option<&str>,
        _reply: Option<&str>,
    ) -> AppResult<SendResult> {
        self.send_file(r, p, c).await
    }
    async fn send_file_with_options(
        &self,
        r: &str,
        p: &str,
        c: Option<&str>,
        rep: Option<&str>,
        _doc: bool,
        _vo: bool,
    ) -> AppResult<SendResult> {
        self.send_file_with_reply(r, p, c, rep).await
    }
    async fn send_audio(&self, recipient: &str, media_path: &str) -> AppResult<SendResult>;
    async fn send_audio_with_options(
        &self,
        r: &str,
        p: &str,
        _rep: Option<&str>,
        _vo: bool,
    ) -> AppResult<SendResult> {
        self.send_audio(r, p).await
    }
    async fn send_sticker(
        &self,
        _r: &str,
        _p: &str,
        _a: Option<&str>,
        _rep: Option<&str>,
    ) -> AppResult<SendResult> {
        unsupported("send_sticker")
    }
    async fn send_poll(
        &self,
        recipient: &str,
        question: &str,
        options: &[String],
        selectable_count: u32,
    ) -> AppResult<SendResult>;
    async fn send_location(
        &self,
        _r: &str,
        _lat: f64,
        _lon: f64,
        _n: Option<&str>,
        _a: Option<&str>,
    ) -> AppResult<SendResult> {
        unsupported("send_location")
    }
    async fn send_contact(
        &self,
        _r: &str,
        _n: &str,
        _ph: &str,
        _org: Option<&str>,
    ) -> AppResult<SendResult> {
        unsupported("send_contact")
    }
    async fn download_media(
        &self,
        message_id: &str,
        chat_jid: &str,
        transcribe: bool,
    ) -> AppResult<DownloadResult>;
    async fn react_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        emoji: &str,
        sender_jid: Option<&str>,
        from_me: bool,
    ) -> AppResult<ActionResult>;
    async fn edit_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        new_text: &str,
    ) -> AppResult<ActionResult>;
    async fn delete_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        admin_sender_jid: Option<&str>,
    ) -> AppResult<ActionResult>;
    async fn forward_message(
        &self,
        source_chat_jid: &str,
        message_id: &str,
        target_recipient: &str,
    ) -> AppResult<SendResult>;
    async fn mark_read(
        &self,
        chat_jid: &str,
        message_ids: &[String],
        sender_jid: Option<&str>,
    ) -> AppResult<ActionResult>;
    async fn fetch_history(&self, chat_jid: &str, count: u32) -> AppResult<ActionResult>;
    async fn list_groups(&self) -> AppResult<Vec<GroupInfo>>;
    async fn locked_chats_status(&self) -> AppResult<LockedChatsStatus> {
        Ok(LockedChatsStatus {
            unlocked: false,
            expires_in_seconds: None,
            unlock_url: None,
            message: None,
        })
    }
    async fn request_locked_chats_unlock(
        &self,
        _ttl: u64,
        _wait: u64,
        _open: bool,
    ) -> AppResult<LockedChatsStatus> {
        unsupported("locked chat unlock")
    }
    async fn lock_chats_session(&self) -> AppResult<ActionResult> {
        Ok(ActionResult {
            success: true,
            message: "Locked chats session closed".to_string(),
            id: None,
        })
    }
    /// Archives or unarchives a chat.
    async fn archive_chat(&self, _jid: &str, _arch: bool) -> AppResult<ActionResult> {
        not_impl("archive_chat")
    }
    async fn pin_chat(&self, _jid: &str, _pin: bool) -> AppResult<ActionResult> {
        not_impl("pin_chat")
    }
    async fn mute_chat(&self, _j: &str, _m: bool, _d: Option<u64>) -> AppResult<ActionResult> {
        not_impl("mute_chat")
    }
    async fn lock_chat(&self, _jid: &str, _lock: bool) -> AppResult<ActionResult> {
        not_impl("lock_chat")
    }
    async fn star_message(
        &self,
        _j: &str,
        _id: &str,
        _me: bool,
        _s: Option<&str>,
        _st: bool,
    ) -> AppResult<ActionResult> {
        not_impl("star_message")
    }
    async fn mark_chat_as_read(&self, _jid: &str, _read: bool) -> AppResult<ActionResult> {
        not_impl("mark_chat_as_read")
    }
    async fn delete_message_for_me(
        &self,
        _j: &str,
        _id: &str,
        _me: bool,
        _s: Option<&str>,
    ) -> AppResult<ActionResult> {
        not_impl("delete_message_for_me")
    }
    async fn clear_chat(&self, _j: &str, _st: bool, _m: bool) -> AppResult<ActionResult> {
        not_impl("clear_chat")
    }
    async fn delete_chat(&self, _jid: &str, _m: bool) -> AppResult<ActionResult> {
        not_impl("delete_chat")
    }
    /// Publishes a text status update.
    async fn post_status_text(
        &self,
        _t: &str,
        _bg: Option<u32>,
        _recs: &[String],
    ) -> AppResult<SendResult> {
        not_impl("post_status_text")
    }
    async fn post_status_media(
        &self,
        _p: &str,
        _c: Option<&str>,
        _recs: &[String],
    ) -> AppResult<SendResult> {
        not_impl("post_status_media")
    }
    async fn revoke_status(&self, _id: &str, _recs: &[String]) -> AppResult<ActionResult> {
        not_impl("revoke_status")
    }
    /// Votes on an existing poll message.
    async fn vote_poll(&self, _j: &str, _id: &str, _o: &[String]) -> AppResult<SendResult> {
        not_impl("vote_poll")
    }
    async fn get_poll_results(&self, _jid: &str, _id: &str) -> AppResult<PollResults> {
        not_impl("get_poll_results")
    }
    #[allow(clippy::too_many_arguments)]
    async fn create_event(
        &self,
        _j: &str,
        _n: &str,
        _d: Option<&str>,
        _st: Option<i64>,
        _et: Option<i64>,
        _lnk: Option<&str>,
        _eg: Option<bool>,
    ) -> AppResult<SendResult> {
        not_impl("create_event")
    }
    async fn respond_event(
        &self,
        _j: &str,
        _id: &str,
        _r: &str,
        _g: Option<i32>,
    ) -> AppResult<SendResult> {
        not_impl("respond_event")
    }
    /// Fetches group metadata and participants.
    async fn get_group_info(&self, _jid: &str) -> AppResult<GroupDetails> {
        not_impl("get_group_info")
    }
    async fn create_group(&self, _sub: &str, _parts: &[String]) -> AppResult<ActionResult> {
        not_impl("create_group")
    }
    async fn update_group_subject(&self, _jid: &str, _sub: &str) -> AppResult<ActionResult> {
        not_impl("update_group_subject")
    }
    async fn update_group_description(
        &self,
        _j: &str,
        _d: Option<&str>,
    ) -> AppResult<ActionResult> {
        not_impl("update_group_description")
    }
    async fn manage_group_participants(
        &self,
        _j: &str,
        _a: &str,
        _p: &[String],
    ) -> AppResult<ActionResult> {
        not_impl("manage_group_participants")
    }
    async fn get_group_invite_link(&self, _jid: &str, _reset: bool) -> AppResult<ActionResult> {
        not_impl("get_group_invite_link")
    }
    async fn get_group_membership_requests(
        &self,
        _j: &str,
    ) -> AppResult<Vec<GroupMembershipRequestInfo>> {
        not_impl("get_group_membership_requests")
    }
    async fn leave_group(&self, _jid: &str) -> AppResult<ActionResult> {
        not_impl("leave_group")
    }
    async fn save_contact(
        &self,
        _j: &str,
        _fn_: Option<&str>,
        _first: Option<&str>,
    ) -> AppResult<ActionResult> {
        not_impl("save_contact")
    }
    async fn remove_contact(&self, _jid: &str) -> AppResult<ActionResult> {
        not_impl("remove_contact")
    }
    async fn list_blocked_contacts(&self) -> AppResult<Vec<BlockedContactInfo>> {
        not_impl("list_blocked_contacts")
    }
    async fn set_contact_blocked(&self, _jid: &str, _b: bool) -> AppResult<ActionResult> {
        not_impl("set_contact_blocked")
    }
    async fn get_profile_picture(&self, _j: &str, _full: bool) -> AppResult<ProfilePictureInfo> {
        not_impl("get_profile_picture")
    }
    async fn update_profile(&self, _p: Option<&str>, _s: Option<&str>) -> AppResult<ActionResult> {
        not_impl("update_profile")
    }
    async fn list_newsletters(&self) -> AppResult<Vec<NewsletterSummary>> {
        not_impl("list_newsletters")
    }
    async fn manage_newsletter(&self, _jid: &str, _act: &str) -> AppResult<ActionResult> {
        not_impl("manage_newsletter")
    }
    async fn get_business_catalog(
        &self,
        _j: &str,
        _l: u32,
        _a: Option<&str>,
    ) -> AppResult<BusinessPayload> {
        not_impl("get_business_catalog")
    }
    async fn get_business_collections(
        &self,
        _j: &str,
        _l: u32,
        _a: Option<&str>,
    ) -> AppResult<BusinessPayload> {
        not_impl("get_business_collections")
    }
    async fn get_business_order(
        &self,
        _j: &str,
        _id: &str,
        _t: &str,
    ) -> AppResult<BusinessPayload> {
        not_impl("get_business_order")
    }
    async fn check_numbers(&self, _ph: &[String]) -> AppResult<Vec<NumberCheckResult>> {
        unsupported("check_numbers")
    }
    async fn trigger_relink(&self, _wait: u64, _open: bool) -> AppResult<RelinkStatus> {
        unsupported("trigger_relink")
    }
    async fn check_update(&self, _bg: bool) -> AppResult<UpdateStatus> {
        unsupported("check_update")
    }
    async fn apply_update(&self, _confirm: bool) -> AppResult<UpdateApplyResult> {
        unsupported("apply_update")
    }
    async fn reject_call(&self, _id: &str, _caller: &str) -> AppResult<ActionResult> {
        unsupported("reject_call")
    }
    async fn create_call_link(&self, _media: &str) -> AppResult<CallLinkInfo> {
        unsupported("create_call_link")
    }
    async fn list_labels(&self) -> AppResult<ChatLabelsSnapshot> {
        unsupported("list_labels")
    }
    async fn manage_label(
        &self,
        _a: &str,
        _id: Option<&str>,
        _n: Option<&str>,
        _c: Option<i32>,
    ) -> AppResult<ActionResult> {
        unsupported("manage_label")
    }
    async fn set_chat_labels(
        &self,
        _j: &str,
        _a: &str,
        _ids: &[String],
    ) -> AppResult<ActionResult> {
        unsupported("set_chat_labels")
    }
    async fn update_group_settings(
        &self,
        _j: &str,
        _ann: Option<bool>,
        _lck: Option<bool>,
        _eph: Option<u32>,
        _app: Option<bool>,
    ) -> AppResult<ActionResult> {
        unsupported("update_group_settings")
    }
    async fn handle_group_membership_requests(
        &self,
        _j: &str,
        _a: &str,
        _p: &[String],
    ) -> AppResult<ActionResult> {
        unsupported("handle_group_membership_requests")
    }
    async fn join_group_by_invite(&self, _i: &str, _p: bool) -> AppResult<GroupInviteOutcome> {
        unsupported("join_group_by_invite")
    }
    async fn list_communities(&self) -> AppResult<Vec<CommunitySummary>> {
        unsupported("list_communities")
    }
    #[allow(clippy::too_many_arguments)]
    async fn manage_community(
        &self,
        _a: &str,
        _j: Option<&str>,
        _n: Option<&str>,
        _d: Option<&str>,
        _s: &[String],
        _p: &[String],
        _rm: bool,
    ) -> AppResult<ActionResult> {
        unsupported("manage_community")
    }
    async fn get_newsletter_messages(
        &self,
        _j: &str,
        _c: u32,
        _b: Option<u64>,
    ) -> AppResult<Vec<NewsletterMessageSummary>> {
        unsupported("get_newsletter_messages")
    }
    async fn check_presence(
        &self,
        _jid: &str,
        _wait_secs: PresenceWaitSecs,
    ) -> AppResult<PresenceInfo> {
        unsupported("check_presence")
    }
    async fn set_outbound_kill_switch(&self, _on: bool) -> AppResult<OutboundSafetyStatus> {
        unsupported("set_outbound_kill_switch")
    }
}

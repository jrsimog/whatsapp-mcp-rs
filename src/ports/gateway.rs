use async_trait::async_trait;

use crate::domain::models::{
    ActionResult, BlockedContactInfo, BusinessPayload, DownloadResult, GroupDetails, GroupInfo,
    GroupMembershipRequestInfo, HealthResponse, LockedChatsStatus, NewsletterSummary,
    NumberCheckResult, PollResults, ProfilePictureInfo, RelinkStatus, SendResult,
};
use crate::domain::telemetry::UsageSummary;
use crate::domain::updater::{UpdateApplyResult, UpdateStatus};
use crate::error::{AppError, AppResult};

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
        recipient: &str,
        media_path: &str,
        caption: Option<&str>,
        _reply_to_message_id: Option<&str>,
    ) -> AppResult<SendResult> {
        self.send_file(recipient, media_path, caption).await
    }

    async fn send_audio(&self, recipient: &str, media_path: &str) -> AppResult<SendResult>;

    async fn send_poll(
        &self,
        recipient: &str,
        question: &str,
        options: &[String],
        selectable_count: u32,
    ) -> AppResult<SendResult>;

    async fn send_location(
        &self,
        _recipient: &str,
        _latitude: f64,
        _longitude: f64,
        _name: Option<&str>,
        _address: Option<&str>,
    ) -> AppResult<SendResult> {
        Err(AppError::Gateway(
            "send_location is not supported by this gateway".to_string(),
        ))
    }

    async fn send_contact(
        &self,
        _recipient: &str,
        _display_name: &str,
        _phone_number: &str,
        _organization: Option<&str>,
    ) -> AppResult<SendResult> {
        Err(AppError::Gateway(
            "send_contact is not supported by this gateway".to_string(),
        ))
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
        _ttl_secs: u64,
        _wait_seconds: u64,
        _open_browser: bool,
    ) -> AppResult<LockedChatsStatus> {
        Err(AppError::Gateway(
            "locked chat unlock is not supported by this gateway".to_string(),
        ))
    }

    async fn lock_chats_session(&self) -> AppResult<ActionResult> {
        Ok(ActionResult {
            success: true,
            message: "Locked chats session closed".to_string(),
            id: None,
        })
    }

    // --- Block 2A: Chat & Message Organization ---

    async fn archive_chat(&self, _chat_jid: &str, _archived: bool) -> AppResult<ActionResult> {
        Err(AppError::Gateway(
            "archive_chat not implemented".to_string(),
        ))
    }

    async fn pin_chat(&self, _chat_jid: &str, _pinned: bool) -> AppResult<ActionResult> {
        Err(AppError::Gateway("pin_chat not implemented".to_string()))
    }

    async fn mute_chat(
        &self,
        _chat_jid: &str,
        _muted: bool,
        _duration_seconds: Option<u64>,
    ) -> AppResult<ActionResult> {
        Err(AppError::Gateway("mute_chat not implemented".to_string()))
    }

    async fn lock_chat(&self, _chat_jid: &str, _locked: bool) -> AppResult<ActionResult> {
        Err(AppError::Gateway("lock_chat not implemented".to_string()))
    }

    async fn star_message(
        &self,
        _chat_jid: &str,
        _message_id: &str,
        _from_me: bool,
        _sender_jid: Option<&str>,
        _starred: bool,
    ) -> AppResult<ActionResult> {
        Err(AppError::Gateway(
            "star_message not implemented".to_string(),
        ))
    }

    async fn mark_chat_as_read(&self, _chat_jid: &str, _read: bool) -> AppResult<ActionResult> {
        Err(AppError::Gateway(
            "mark_chat_as_read not implemented".to_string(),
        ))
    }

    async fn delete_message_for_me(
        &self,
        _chat_jid: &str,
        _message_id: &str,
        _from_me: bool,
        _sender_jid: Option<&str>,
    ) -> AppResult<ActionResult> {
        Err(AppError::Gateway(
            "delete_message_for_me not implemented".to_string(),
        ))
    }

    async fn clear_chat(
        &self,
        _chat_jid: &str,
        _delete_starred: bool,
        _delete_media: bool,
    ) -> AppResult<ActionResult> {
        Err(AppError::Gateway("clear_chat not implemented".to_string()))
    }

    async fn delete_chat(&self, _chat_jid: &str, _delete_media: bool) -> AppResult<ActionResult> {
        Err(AppError::Gateway("delete_chat not implemented".to_string()))
    }

    // --- Block 2B: Statuses ---

    async fn post_status_text(
        &self,
        _text: &str,
        _background_argb: Option<u32>,
        _recipients: &[String],
    ) -> AppResult<SendResult> {
        Err(AppError::Gateway(
            "post_status_text not implemented".to_string(),
        ))
    }

    async fn post_status_media(
        &self,
        _media_path: &str,
        _caption: Option<&str>,
        _recipients: &[String],
    ) -> AppResult<SendResult> {
        Err(AppError::Gateway(
            "post_status_media not implemented".to_string(),
        ))
    }

    async fn revoke_status(
        &self,
        _message_id: &str,
        _recipients: &[String],
    ) -> AppResult<ActionResult> {
        Err(AppError::Gateway(
            "revoke_status not implemented".to_string(),
        ))
    }

    // --- Block 2C: Polls & Events ---

    async fn vote_poll(
        &self,
        _chat_jid: &str,
        _poll_message_id: &str,
        _selected_options: &[String],
    ) -> AppResult<SendResult> {
        Err(AppError::Gateway("vote_poll not implemented".to_string()))
    }

    async fn get_poll_results(
        &self,
        _chat_jid: &str,
        _poll_message_id: &str,
    ) -> AppResult<PollResults> {
        Err(AppError::Gateway(
            "get_poll_results not implemented".to_string(),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    async fn create_event(
        &self,
        _chat_jid: &str,
        _name: &str,
        _description: Option<&str>,
        _start_time: Option<i64>,
        _end_time: Option<i64>,
        _join_link: Option<&str>,
        _extra_guests_allowed: Option<bool>,
    ) -> AppResult<SendResult> {
        Err(AppError::Gateway(
            "create_event not implemented".to_string(),
        ))
    }

    async fn respond_event(
        &self,
        _chat_jid: &str,
        _event_message_id: &str,
        _response: &str,
        _extra_guest_count: Option<i32>,
    ) -> AppResult<SendResult> {
        Err(AppError::Gateway(
            "respond_event not implemented".to_string(),
        ))
    }

    // --- Block 3: Groups, Contacts/Profile/Newsletters, Business ---

    async fn get_group_info(&self, _group_jid: &str) -> AppResult<GroupDetails> {
        Err(AppError::Gateway(
            "get_group_info not implemented".to_string(),
        ))
    }

    async fn create_group(
        &self,
        _subject: &str,
        _participants: &[String],
    ) -> AppResult<ActionResult> {
        Err(AppError::Gateway(
            "create_group not implemented".to_string(),
        ))
    }

    async fn update_group_subject(
        &self,
        _group_jid: &str,
        _subject: &str,
    ) -> AppResult<ActionResult> {
        Err(AppError::Gateway(
            "update_group_subject not implemented".to_string(),
        ))
    }

    async fn update_group_description(
        &self,
        _group_jid: &str,
        _description: Option<&str>,
    ) -> AppResult<ActionResult> {
        Err(AppError::Gateway(
            "update_group_description not implemented".to_string(),
        ))
    }

    async fn manage_group_participants(
        &self,
        _group_jid: &str,
        _action: &str,
        _participants: &[String],
    ) -> AppResult<ActionResult> {
        Err(AppError::Gateway(
            "manage_group_participants not implemented".to_string(),
        ))
    }

    async fn get_group_invite_link(
        &self,
        _group_jid: &str,
        _reset: bool,
    ) -> AppResult<ActionResult> {
        Err(AppError::Gateway(
            "get_group_invite_link not implemented".to_string(),
        ))
    }

    async fn get_group_membership_requests(
        &self,
        _group_jid: &str,
    ) -> AppResult<Vec<GroupMembershipRequestInfo>> {
        Err(AppError::Gateway(
            "get_group_membership_requests not implemented".to_string(),
        ))
    }

    async fn leave_group(&self, _group_jid: &str) -> AppResult<ActionResult> {
        Err(AppError::Gateway("leave_group not implemented".to_string()))
    }

    async fn save_contact(
        &self,
        _jid: &str,
        _full_name: Option<&str>,
        _first_name: Option<&str>,
    ) -> AppResult<ActionResult> {
        Err(AppError::Gateway(
            "save_contact not implemented".to_string(),
        ))
    }

    async fn remove_contact(&self, _jid: &str) -> AppResult<ActionResult> {
        Err(AppError::Gateway(
            "remove_contact not implemented".to_string(),
        ))
    }

    async fn list_blocked_contacts(&self) -> AppResult<Vec<BlockedContactInfo>> {
        Err(AppError::Gateway(
            "list_blocked_contacts not implemented".to_string(),
        ))
    }

    async fn set_contact_blocked(&self, _jid: &str, _blocked: bool) -> AppResult<ActionResult> {
        Err(AppError::Gateway(
            "set_contact_blocked not implemented".to_string(),
        ))
    }

    async fn get_profile_picture(
        &self,
        _jid: &str,
        _full_resolution: bool,
    ) -> AppResult<ProfilePictureInfo> {
        Err(AppError::Gateway(
            "get_profile_picture not implemented".to_string(),
        ))
    }

    async fn update_profile(
        &self,
        _push_name: Option<&str>,
        _status_text: Option<&str>,
    ) -> AppResult<ActionResult> {
        Err(AppError::Gateway(
            "update_profile not implemented".to_string(),
        ))
    }

    async fn list_newsletters(&self) -> AppResult<Vec<NewsletterSummary>> {
        Err(AppError::Gateway(
            "list_newsletters not implemented".to_string(),
        ))
    }

    async fn manage_newsletter(
        &self,
        _newsletter_jid: &str,
        _action: &str,
    ) -> AppResult<ActionResult> {
        Err(AppError::Gateway(
            "manage_newsletter not implemented".to_string(),
        ))
    }

    async fn get_business_catalog(
        &self,
        _jid: &str,
        _limit: u32,
        _after: Option<&str>,
    ) -> AppResult<BusinessPayload> {
        Err(AppError::Gateway(
            "get_business_catalog not implemented".to_string(),
        ))
    }

    async fn get_business_collections(
        &self,
        _jid: &str,
        _limit: u32,
        _after: Option<&str>,
    ) -> AppResult<BusinessPayload> {
        Err(AppError::Gateway(
            "get_business_collections not implemented".to_string(),
        ))
    }

    async fn get_business_order(
        &self,
        _jid: &str,
        _order_id: &str,
        _token: &str,
    ) -> AppResult<BusinessPayload> {
        Err(AppError::Gateway(
            "get_business_order not implemented".to_string(),
        ))
    }

    async fn check_numbers(&self, _phones: &[String]) -> AppResult<Vec<NumberCheckResult>> {
        Err(AppError::Gateway(
            "check_numbers is not supported by this gateway".to_string(),
        ))
    }

    async fn trigger_relink(
        &self,
        _wait_seconds: u64,
        _open_browser: bool,
    ) -> AppResult<RelinkStatus> {
        Err(AppError::Gateway(
            "trigger_relink is not supported by this gateway".to_string(),
        ))
    }

    async fn check_update(&self, _background: bool) -> AppResult<UpdateStatus> {
        Err(AppError::Gateway(
            "check_update is not supported by this gateway".to_string(),
        ))
    }

    async fn apply_update(&self, _confirm_restart: bool) -> AppResult<UpdateApplyResult> {
        Err(AppError::Gateway(
            "apply_update is not supported by this gateway".to_string(),
        ))
    }
}

use async_trait::async_trait;

use super::NativeWhatsAppAdapter;
use crate::domain::models::{
    ActionResult, BlockedContactInfo, BusinessPayload, CallLinkInfo, ChatLabelsSnapshot,
    CommunitySummary, DownloadResult, GroupDetails, GroupInfo, GroupInviteOutcome,
    GroupMembershipRequestInfo, HealthResponse, LockedChatsStatus, NewsletterMessageSummary,
    NewsletterSummary, NumberCheckResult, PollResults, ProfilePictureInfo, RelinkStatus,
    SendResult,
};
use crate::domain::telemetry::UsageSummary;
use crate::domain::updater::{UpdateApplyResult, UpdateStatus};
use crate::error::AppResult;
use crate::ports::gateway::WhatsAppGateway;

#[async_trait]
impl WhatsAppGateway for NativeWhatsAppAdapter {
    async fn health(&self) -> AppResult<HealthResponse> {
        self.impl_health().await
    }

    async fn usage_stats(&self, window_hours: u64) -> AppResult<UsageSummary> {
        self.impl_usage_stats(window_hours).await
    }

    async fn send_text(
        &self,
        recipient: &str,
        message: &str,
        reply_to_message_id: Option<&str>,
        mentions: &[String],
        typing_seconds: u8,
    ) -> AppResult<SendResult> {
        self.impl_send_text(
            recipient,
            message,
            reply_to_message_id,
            mentions,
            typing_seconds,
        )
        .await
    }

    async fn send_file(
        &self,
        recipient: &str,
        media_path: &str,
        caption: Option<&str>,
    ) -> AppResult<SendResult> {
        self.impl_send_file(recipient, media_path, caption).await
    }

    async fn send_file_with_reply(
        &self,
        recipient: &str,
        media_path: &str,
        caption: Option<&str>,
        reply_to_message_id: Option<&str>,
    ) -> AppResult<SendResult> {
        self.impl_send_file_with_reply(recipient, media_path, caption, reply_to_message_id)
            .await
    }

    async fn send_file_with_options(
        &self,
        recipient: &str,
        media_path: &str,
        caption: Option<&str>,
        reply_to_message_id: Option<&str>,
        as_document: bool,
        view_once: bool,
    ) -> AppResult<SendResult> {
        self.impl_send_file_with_options(
            recipient,
            media_path,
            caption,
            reply_to_message_id,
            as_document,
            view_once,
        )
        .await
    }

    async fn send_audio(&self, recipient: &str, media_path: &str) -> AppResult<SendResult> {
        self.impl_send_audio(recipient, media_path).await
    }

    async fn send_audio_with_options(
        &self,
        recipient: &str,
        media_path: &str,
        reply_to_message_id: Option<&str>,
        view_once: bool,
    ) -> AppResult<SendResult> {
        self.impl_send_audio_with_options(recipient, media_path, reply_to_message_id, view_once)
            .await
    }

    async fn send_sticker(
        &self,
        recipient: &str,
        media_path: &str,
        audio_path: Option<&str>,
        reply_to_message_id: Option<&str>,
    ) -> AppResult<SendResult> {
        self.impl_send_sticker(recipient, media_path, audio_path, reply_to_message_id)
            .await
    }

    async fn send_poll(
        &self,
        recipient: &str,
        question: &str,
        options: &[String],
        selectable_count: u32,
    ) -> AppResult<SendResult> {
        self.impl_send_poll(recipient, question, options, selectable_count)
            .await
    }

    async fn send_location(
        &self,
        recipient: &str,
        latitude: f64,
        longitude: f64,
        name: Option<&str>,
        address: Option<&str>,
    ) -> AppResult<SendResult> {
        self.impl_send_location(recipient, latitude, longitude, name, address)
            .await
    }

    async fn send_contact(
        &self,
        recipient: &str,
        display_name: &str,
        phone_number: &str,
        organization: Option<&str>,
    ) -> AppResult<SendResult> {
        self.impl_send_contact(recipient, display_name, phone_number, organization)
            .await
    }

    async fn download_media(
        &self,
        message_id: &str,
        chat_jid: &str,
        transcribe: bool,
    ) -> AppResult<DownloadResult> {
        self.impl_download_media(message_id, chat_jid, transcribe)
            .await
    }

    async fn react_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        emoji: &str,
        sender_jid: Option<&str>,
        from_me: bool,
    ) -> AppResult<ActionResult> {
        self.impl_react_message(chat_jid, message_id, emoji, sender_jid, from_me)
            .await
    }

    async fn edit_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        new_text: &str,
    ) -> AppResult<ActionResult> {
        self.impl_edit_message(chat_jid, message_id, new_text).await
    }

    async fn delete_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        admin_sender_jid: Option<&str>,
    ) -> AppResult<ActionResult> {
        self.impl_delete_message(chat_jid, message_id, admin_sender_jid)
            .await
    }

    async fn forward_message(
        &self,
        source_chat_jid: &str,
        message_id: &str,
        target_recipient: &str,
    ) -> AppResult<SendResult> {
        self.impl_forward_message(source_chat_jid, message_id, target_recipient)
            .await
    }

    async fn mark_read(
        &self,
        chat_jid: &str,
        message_ids: &[String],
        sender_jid: Option<&str>,
    ) -> AppResult<ActionResult> {
        self.impl_mark_read(chat_jid, message_ids, sender_jid).await
    }

    async fn fetch_history(&self, chat_jid: &str, count: u32) -> AppResult<ActionResult> {
        self.impl_fetch_history(chat_jid, count).await
    }

    async fn list_groups(&self) -> AppResult<Vec<GroupInfo>> {
        self.impl_list_groups().await
    }

    async fn locked_chats_status(&self) -> AppResult<LockedChatsStatus> {
        self.impl_locked_chats_status().await
    }

    async fn request_locked_chats_unlock(
        &self,
        ttl_secs: u64,
        wait_seconds: u64,
        open_browser: bool,
    ) -> AppResult<LockedChatsStatus> {
        self.impl_request_locked_chats_unlock(ttl_secs, wait_seconds, open_browser)
            .await
    }

    async fn lock_chats_session(&self) -> AppResult<ActionResult> {
        self.impl_lock_chats_session().await
    }

    async fn archive_chat(&self, chat_jid: &str, archived: bool) -> AppResult<ActionResult> {
        self.impl_archive_chat(chat_jid, archived).await
    }

    async fn pin_chat(&self, chat_jid: &str, pinned: bool) -> AppResult<ActionResult> {
        self.impl_pin_chat(chat_jid, pinned).await
    }

    async fn mute_chat(
        &self,
        chat_jid: &str,
        muted: bool,
        duration_seconds: Option<u64>,
    ) -> AppResult<ActionResult> {
        self.impl_mute_chat(chat_jid, muted, duration_seconds).await
    }

    async fn lock_chat(&self, chat_jid: &str, locked: bool) -> AppResult<ActionResult> {
        self.impl_lock_chat(chat_jid, locked).await
    }

    async fn star_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        from_me: bool,
        sender_jid: Option<&str>,
        starred: bool,
    ) -> AppResult<ActionResult> {
        self.impl_star_message(chat_jid, message_id, from_me, sender_jid, starred)
            .await
    }

    async fn mark_chat_as_read(&self, chat_jid: &str, read: bool) -> AppResult<ActionResult> {
        self.impl_mark_chat_as_read(chat_jid, read).await
    }

    async fn delete_message_for_me(
        &self,
        chat_jid: &str,
        message_id: &str,
        from_me: bool,
        sender_jid: Option<&str>,
    ) -> AppResult<ActionResult> {
        self.impl_delete_message_for_me(chat_jid, message_id, from_me, sender_jid)
            .await
    }

    async fn clear_chat(
        &self,
        chat_jid: &str,
        delete_starred: bool,
        delete_media: bool,
    ) -> AppResult<ActionResult> {
        self.impl_clear_chat(chat_jid, delete_starred, delete_media)
            .await
    }

    async fn delete_chat(&self, chat_jid: &str, delete_media: bool) -> AppResult<ActionResult> {
        self.impl_delete_chat(chat_jid, delete_media).await
    }

    async fn post_status_text(
        &self,
        text: &str,
        background_argb: Option<u32>,
        recipients: &[String],
    ) -> AppResult<SendResult> {
        self.impl_post_status_text(text, background_argb, recipients)
            .await
    }

    async fn post_status_media(
        &self,
        media_path: &str,
        caption: Option<&str>,
        recipients: &[String],
    ) -> AppResult<SendResult> {
        self.impl_post_status_media(media_path, caption, recipients)
            .await
    }

    async fn revoke_status(
        &self,
        message_id: &str,
        recipients: &[String],
    ) -> AppResult<ActionResult> {
        self.impl_revoke_status(message_id, recipients).await
    }

    async fn vote_poll(
        &self,
        chat_jid: &str,
        poll_message_id: &str,
        selected_options: &[String],
    ) -> AppResult<SendResult> {
        self.impl_vote_poll(chat_jid, poll_message_id, selected_options)
            .await
    }

    async fn get_poll_results(
        &self,
        chat_jid: &str,
        poll_message_id: &str,
    ) -> AppResult<PollResults> {
        self.impl_get_poll_results(chat_jid, poll_message_id).await
    }

    async fn create_event(
        &self,
        chat_jid: &str,
        name: &str,
        description: Option<&str>,
        start_time: Option<i64>,
        end_time: Option<i64>,
        join_link: Option<&str>,
        extra_guests_allowed: Option<bool>,
    ) -> AppResult<SendResult> {
        self.impl_create_event(
            chat_jid,
            name,
            description,
            start_time,
            end_time,
            join_link,
            extra_guests_allowed,
        )
        .await
    }

    async fn respond_event(
        &self,
        chat_jid: &str,
        event_message_id: &str,
        response: &str,
        extra_guest_count: Option<i32>,
    ) -> AppResult<SendResult> {
        self.impl_respond_event(chat_jid, event_message_id, response, extra_guest_count)
            .await
    }

    async fn get_group_info(&self, group_jid: &str) -> AppResult<GroupDetails> {
        self.impl_get_group_info(group_jid).await
    }

    async fn create_group(
        &self,
        subject: &str,
        participants: &[String],
    ) -> AppResult<ActionResult> {
        self.impl_create_group(subject, participants).await
    }

    async fn update_group_subject(
        &self,
        group_jid: &str,
        subject: &str,
    ) -> AppResult<ActionResult> {
        self.impl_update_group_subject(group_jid, subject).await
    }

    async fn update_group_description(
        &self,
        group_jid: &str,
        description: Option<&str>,
    ) -> AppResult<ActionResult> {
        self.impl_update_group_description(group_jid, description)
            .await
    }

    async fn manage_group_participants(
        &self,
        group_jid: &str,
        action: &str,
        participants: &[String],
    ) -> AppResult<ActionResult> {
        self.impl_manage_group_participants(group_jid, action, participants)
            .await
    }

    async fn get_group_invite_link(&self, group_jid: &str, reset: bool) -> AppResult<ActionResult> {
        self.impl_get_group_invite_link(group_jid, reset).await
    }

    async fn get_group_membership_requests(
        &self,
        group_jid: &str,
    ) -> AppResult<Vec<GroupMembershipRequestInfo>> {
        self.impl_get_group_membership_requests(group_jid).await
    }

    async fn leave_group(&self, group_jid: &str) -> AppResult<ActionResult> {
        self.impl_leave_group(group_jid).await
    }

    async fn save_contact(
        &self,
        jid: &str,
        full_name: Option<&str>,
        first_name: Option<&str>,
    ) -> AppResult<ActionResult> {
        self.impl_save_contact(jid, full_name, first_name).await
    }

    async fn remove_contact(&self, jid: &str) -> AppResult<ActionResult> {
        self.impl_remove_contact(jid).await
    }

    async fn list_blocked_contacts(&self) -> AppResult<Vec<BlockedContactInfo>> {
        self.impl_list_blocked_contacts().await
    }

    async fn set_contact_blocked(&self, jid: &str, blocked: bool) -> AppResult<ActionResult> {
        self.impl_set_contact_blocked(jid, blocked).await
    }

    async fn get_profile_picture(
        &self,
        jid: &str,
        full_resolution: bool,
    ) -> AppResult<ProfilePictureInfo> {
        self.impl_get_profile_picture(jid, full_resolution).await
    }

    async fn update_profile(
        &self,
        push_name: Option<&str>,
        status_text: Option<&str>,
    ) -> AppResult<ActionResult> {
        self.impl_update_profile(push_name, status_text).await
    }

    async fn list_newsletters(&self) -> AppResult<Vec<NewsletterSummary>> {
        self.impl_list_newsletters().await
    }

    async fn manage_newsletter(
        &self,
        newsletter_jid: &str,
        action: &str,
    ) -> AppResult<ActionResult> {
        self.impl_manage_newsletter(newsletter_jid, action).await
    }

    async fn get_business_catalog(
        &self,
        jid: &str,
        limit: u32,
        after: Option<&str>,
    ) -> AppResult<BusinessPayload> {
        self.impl_get_business_catalog(jid, limit, after).await
    }

    async fn get_business_collections(
        &self,
        jid: &str,
        limit: u32,
        after: Option<&str>,
    ) -> AppResult<BusinessPayload> {
        self.impl_get_business_collections(jid, limit, after).await
    }

    async fn get_business_order(
        &self,
        jid: &str,
        order_id: &str,
        token: &str,
    ) -> AppResult<BusinessPayload> {
        self.impl_get_business_order(jid, order_id, token).await
    }

    async fn check_numbers(&self, phones: &[String]) -> AppResult<Vec<NumberCheckResult>> {
        self.impl_check_numbers(phones).await
    }

    async fn trigger_relink(
        &self,
        wait_seconds: u64,
        open_browser: bool,
    ) -> AppResult<RelinkStatus> {
        self.impl_trigger_relink(wait_seconds, open_browser).await
    }

    async fn check_update(&self, background: bool) -> AppResult<UpdateStatus> {
        self.impl_check_update(background).await
    }

    async fn apply_update(&self, confirm_restart: bool) -> AppResult<UpdateApplyResult> {
        self.impl_apply_update(confirm_restart).await
    }

    async fn reject_call(&self, call_id: &str, caller_jid: &str) -> AppResult<ActionResult> {
        self.impl_reject_call(call_id, caller_jid).await
    }

    async fn create_call_link(&self, media: &str) -> AppResult<CallLinkInfo> {
        self.impl_create_call_link(media).await
    }

    async fn list_labels(&self) -> AppResult<ChatLabelsSnapshot> {
        self.impl_list_labels().await
    }

    async fn manage_label(
        &self,
        action: &str,
        label_id: Option<&str>,
        name: Option<&str>,
        color: Option<i32>,
    ) -> AppResult<ActionResult> {
        self.impl_manage_label(action, label_id, name, color).await
    }

    async fn set_chat_labels(
        &self,
        chat_jid: &str,
        action: &str,
        label_ids: &[String],
    ) -> AppResult<ActionResult> {
        self.impl_set_chat_labels(chat_jid, action, label_ids).await
    }

    async fn update_group_settings(
        &self,
        group_jid: &str,
        announce_only: Option<bool>,
        locked_info: Option<bool>,
        ephemeral_seconds: Option<u32>,
        membership_approval: Option<bool>,
    ) -> AppResult<ActionResult> {
        self.impl_update_group_settings(
            group_jid,
            announce_only,
            locked_info,
            ephemeral_seconds,
            membership_approval,
        )
        .await
    }

    async fn handle_group_membership_requests(
        &self,
        group_jid: &str,
        action: &str,
        participants: &[String],
    ) -> AppResult<ActionResult> {
        self.impl_handle_group_membership_requests(group_jid, action, participants)
            .await
    }

    async fn join_group_by_invite(
        &self,
        invite: &str,
        preview_only: bool,
    ) -> AppResult<GroupInviteOutcome> {
        self.impl_join_group_by_invite(invite, preview_only).await
    }

    async fn list_communities(&self) -> AppResult<Vec<CommunitySummary>> {
        self.impl_list_communities().await
    }

    #[allow(clippy::too_many_arguments)]
    async fn manage_community(
        &self,
        action: &str,
        community_jid: Option<&str>,
        name: Option<&str>,
        description: Option<&str>,
        subgroup_jids: &[String],
        participants: &[String],
        remove_orphan_members: bool,
    ) -> AppResult<ActionResult> {
        self.impl_manage_community(
            action,
            community_jid,
            name,
            description,
            subgroup_jids,
            participants,
            remove_orphan_members,
        )
        .await
    }

    async fn get_newsletter_messages(
        &self,
        newsletter_jid: &str,
        count: u32,
        before_server_id: Option<u64>,
    ) -> AppResult<Vec<NewsletterMessageSummary>> {
        self.impl_get_newsletter_messages(newsletter_jid, count, before_server_id)
            .await
    }
}

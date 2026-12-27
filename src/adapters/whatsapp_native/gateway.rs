//! Thin `WhatsAppGateway` trait delegation for [`NativeWhatsAppAdapter`].

use async_trait::async_trait;

use super::NativeWhatsAppAdapter;
use crate::domain::models::{
    ActionResult, BlockedContactInfo, BusinessPayload, CallLinkInfo, ChatLabelsSnapshot,
    CommunitySummary, DownloadResult, GroupDetails, GroupInfo, GroupInviteOutcome,
    GroupMembershipRequestInfo, HealthResponse, LockedChatsStatus, NewsletterMessageSummary,
    NewsletterSummary, NumberCheckResult, PollResults, PresenceInfo, ProfilePictureInfo,
    RelinkStatus, SendResult,
};
use crate::domain::presence::PresenceWaitSecs;
use crate::domain::telemetry::UsageSummary;
use crate::domain::updater::{UpdateApplyResult, UpdateStatus};
use crate::error::AppResult;
use crate::ports::gateway::WhatsAppGateway;

macro_rules! delegate_native_gateway {
    ($( $(#[$meta:meta])* fn $name:ident ( &self $(, $arg:ident : $ty:ty)* $(,)? ) -> $ret:ty => $target:ident ; )*) => {
        #[async_trait]
        impl WhatsAppGateway for NativeWhatsAppAdapter {
            $(
                $(#[$meta])*
                async fn $name(&self $(, $arg : $ty)*) -> $ret {
                    self.$target($($arg),*).await
                }
            )*
        }
    };
}

delegate_native_gateway! {
    fn health(&self) -> AppResult<HealthResponse> => impl_health;
    fn usage_stats(&self, window_hours: u64) -> AppResult<UsageSummary> => impl_usage_stats;
    fn send_text(&self, recipient: &str, message: &str, reply_to_message_id: Option<&str>, mentions: &[String], typing_seconds: u8) -> AppResult<SendResult> => impl_send_text;
    fn send_file(&self, recipient: &str, media_path: &str, caption: Option<&str>) -> AppResult<SendResult> => impl_send_file;
    fn send_file_with_reply(&self, recipient: &str, media_path: &str, caption: Option<&str>, reply_to_message_id: Option<&str>) -> AppResult<SendResult> => impl_send_file_with_reply;
    fn send_file_with_options(&self, recipient: &str, media_path: &str, caption: Option<&str>, reply_to_message_id: Option<&str>, as_document: bool, view_once: bool) -> AppResult<SendResult> => impl_send_file_with_options;
    fn send_audio(&self, recipient: &str, media_path: &str) -> AppResult<SendResult> => impl_send_audio;
    fn send_audio_with_options(&self, recipient: &str, media_path: &str, reply_to_message_id: Option<&str>, view_once: bool) -> AppResult<SendResult> => impl_send_audio_with_options;
    fn send_sticker(&self, recipient: &str, media_path: &str, audio_path: Option<&str>, reply_to_message_id: Option<&str>) -> AppResult<SendResult> => impl_send_sticker;
    fn send_poll(&self, recipient: &str, question: &str, options: &[String], selectable_count: u32) -> AppResult<SendResult> => impl_send_poll;
    fn send_location(&self, recipient: &str, latitude: f64, longitude: f64, name: Option<&str>, address: Option<&str>) -> AppResult<SendResult> => impl_send_location;
    fn send_contact(&self, recipient: &str, display_name: &str, phone_number: &str, organization: Option<&str>) -> AppResult<SendResult> => impl_send_contact;
    fn download_media(&self, message_id: &str, chat_jid: &str, transcribe: bool) -> AppResult<DownloadResult> => impl_download_media;
    fn react_message(&self, chat_jid: &str, message_id: &str, emoji: &str, sender_jid: Option<&str>, from_me: bool) -> AppResult<ActionResult> => impl_react_message;
    fn edit_message(&self, chat_jid: &str, message_id: &str, new_text: &str) -> AppResult<ActionResult> => impl_edit_message;
    fn delete_message(&self, chat_jid: &str, message_id: &str, admin_sender_jid: Option<&str>) -> AppResult<ActionResult> => impl_delete_message;
    fn forward_message(&self, source_chat_jid: &str, message_id: &str, target_recipient: &str) -> AppResult<SendResult> => impl_forward_message;
    fn mark_read(&self, chat_jid: &str, message_ids: &[String], sender_jid: Option<&str>) -> AppResult<ActionResult> => impl_mark_read;
    fn fetch_history(&self, chat_jid: &str, count: u32) -> AppResult<ActionResult> => impl_fetch_history;
    fn list_groups(&self) -> AppResult<Vec<GroupInfo>> => impl_list_groups;
    fn locked_chats_status(&self) -> AppResult<LockedChatsStatus> => impl_locked_chats_status;
    fn request_locked_chats_unlock(&self, ttl_secs: u64, wait_seconds: u64, open_browser: bool) -> AppResult<LockedChatsStatus> => impl_request_locked_chats_unlock;
    fn lock_chats_session(&self) -> AppResult<ActionResult> => impl_lock_chats_session;
    fn archive_chat(&self, chat_jid: &str, archived: bool) -> AppResult<ActionResult> => impl_archive_chat;
    fn pin_chat(&self, chat_jid: &str, pinned: bool) -> AppResult<ActionResult> => impl_pin_chat;
    fn mute_chat(&self, chat_jid: &str, muted: bool, duration_seconds: Option<u64>) -> AppResult<ActionResult> => impl_mute_chat;
    fn lock_chat(&self, chat_jid: &str, locked: bool) -> AppResult<ActionResult> => impl_lock_chat;
    fn star_message(&self, chat_jid: &str, message_id: &str, from_me: bool, sender_jid: Option<&str>, starred: bool) -> AppResult<ActionResult> => impl_star_message;
    fn mark_chat_as_read(&self, chat_jid: &str, read: bool) -> AppResult<ActionResult> => impl_mark_chat_as_read;
    fn delete_message_for_me(&self, chat_jid: &str, message_id: &str, from_me: bool, sender_jid: Option<&str>) -> AppResult<ActionResult> => impl_delete_message_for_me;
    fn clear_chat(&self, chat_jid: &str, delete_starred: bool, delete_media: bool) -> AppResult<ActionResult> => impl_clear_chat;
    fn delete_chat(&self, chat_jid: &str, delete_media: bool) -> AppResult<ActionResult> => impl_delete_chat;
    fn post_status_text(&self, text: &str, background_argb: Option<u32>, recipients: &[String]) -> AppResult<SendResult> => impl_post_status_text;
    fn post_status_media(&self, media_path: &str, caption: Option<&str>, recipients: &[String]) -> AppResult<SendResult> => impl_post_status_media;
    fn revoke_status(&self, message_id: &str, recipients: &[String]) -> AppResult<ActionResult> => impl_revoke_status;
    fn vote_poll(&self, chat_jid: &str, poll_message_id: &str, selected_options: &[String]) -> AppResult<SendResult> => impl_vote_poll;
    fn get_poll_results(&self, chat_jid: &str, poll_message_id: &str) -> AppResult<PollResults> => impl_get_poll_results;
    fn create_event(&self, chat_jid: &str, name: &str, description: Option<&str>, start_time: Option<i64>, end_time: Option<i64>, join_link: Option<&str>, extra_guests_allowed: Option<bool>) -> AppResult<SendResult> => impl_create_event;
    fn respond_event(&self, chat_jid: &str, event_message_id: &str, response: &str, extra_guest_count: Option<i32>) -> AppResult<SendResult> => impl_respond_event;
    fn get_group_info(&self, group_jid: &str) -> AppResult<GroupDetails> => impl_get_group_info;
    fn create_group(&self, subject: &str, participants: &[String]) -> AppResult<ActionResult> => impl_create_group;
    fn update_group_subject(&self, group_jid: &str, subject: &str) -> AppResult<ActionResult> => impl_update_group_subject;
    fn update_group_description(&self, group_jid: &str, description: Option<&str>) -> AppResult<ActionResult> => impl_update_group_description;
    fn manage_group_participants(&self, group_jid: &str, action: &str, participants: &[String]) -> AppResult<ActionResult> => impl_manage_group_participants;
    fn get_group_invite_link(&self, group_jid: &str, reset: bool) -> AppResult<ActionResult> => impl_get_group_invite_link;
    fn get_group_membership_requests(&self, group_jid: &str) -> AppResult<Vec<GroupMembershipRequestInfo>> => impl_get_group_membership_requests;
    fn leave_group(&self, group_jid: &str) -> AppResult<ActionResult> => impl_leave_group;
    fn save_contact(&self, jid: &str, full_name: Option<&str>, first_name: Option<&str>) -> AppResult<ActionResult> => impl_save_contact;
    fn remove_contact(&self, jid: &str) -> AppResult<ActionResult> => impl_remove_contact;
    fn list_blocked_contacts(&self) -> AppResult<Vec<BlockedContactInfo>> => impl_list_blocked_contacts;
    fn set_contact_blocked(&self, jid: &str, blocked: bool) -> AppResult<ActionResult> => impl_set_contact_blocked;
    fn get_profile_picture(&self, jid: &str, full_resolution: bool) -> AppResult<ProfilePictureInfo> => impl_get_profile_picture;
    fn update_profile(&self, push_name: Option<&str>, status_text: Option<&str>) -> AppResult<ActionResult> => impl_update_profile;
    fn list_newsletters(&self) -> AppResult<Vec<NewsletterSummary>> => impl_list_newsletters;
    fn manage_newsletter(&self, newsletter_jid: &str, action: &str) -> AppResult<ActionResult> => impl_manage_newsletter;
    fn get_business_catalog(&self, jid: &str, limit: u32, after: Option<&str>) -> AppResult<BusinessPayload> => impl_get_business_catalog;
    fn get_business_collections(&self, jid: &str, limit: u32, after: Option<&str>) -> AppResult<BusinessPayload> => impl_get_business_collections;
    fn get_business_order(&self, jid: &str, order_id: &str, token: &str) -> AppResult<BusinessPayload> => impl_get_business_order;
    fn check_numbers(&self, phones: &[String]) -> AppResult<Vec<NumberCheckResult>> => impl_check_numbers;
    fn trigger_relink(&self, wait_seconds: u64, open_browser: bool) -> AppResult<RelinkStatus> => impl_trigger_relink;
    fn check_update(&self, background: bool) -> AppResult<UpdateStatus> => impl_check_update;
    fn apply_update(&self, confirm_restart: bool) -> AppResult<UpdateApplyResult> => impl_apply_update;
    fn reject_call(&self, call_id: &str, caller_jid: &str) -> AppResult<ActionResult> => impl_reject_call;
    fn create_call_link(&self, media: &str) -> AppResult<CallLinkInfo> => impl_create_call_link;
    fn list_labels(&self) -> AppResult<ChatLabelsSnapshot> => impl_list_labels;
    fn manage_label(&self, action: &str, label_id: Option<&str>, name: Option<&str>, color: Option<i32>) -> AppResult<ActionResult> => impl_manage_label;
    fn set_chat_labels(&self, chat_jid: &str, action: &str, label_ids: &[String]) -> AppResult<ActionResult> => impl_set_chat_labels;
    fn update_group_settings(&self, group_jid: &str, announce_only: Option<bool>, locked_info: Option<bool>, ephemeral_seconds: Option<u32>, membership_approval: Option<bool>) -> AppResult<ActionResult> => impl_update_group_settings;
    fn handle_group_membership_requests(&self, group_jid: &str, action: &str, participants: &[String]) -> AppResult<ActionResult> => impl_handle_group_membership_requests;
    fn join_group_by_invite(&self, invite: &str, preview_only: bool) -> AppResult<GroupInviteOutcome> => impl_join_group_by_invite;
    fn list_communities(&self) -> AppResult<Vec<CommunitySummary>> => impl_list_communities;
    #[allow(clippy::too_many_arguments)]
    fn manage_community(&self, action: &str, community_jid: Option<&str>, name: Option<&str>, description: Option<&str>, subgroup_jids: &[String], participants: &[String], remove_orphan_members: bool) -> AppResult<ActionResult> => impl_manage_community;
    fn get_newsletter_messages(&self, newsletter_jid: &str, count: u32, before_server_id: Option<u64>) -> AppResult<Vec<NewsletterMessageSummary>> => impl_get_newsletter_messages;
    fn check_presence(&self, jid: &str, wait_secs: PresenceWaitSecs) -> AppResult<PresenceInfo> => impl_check_presence;
}

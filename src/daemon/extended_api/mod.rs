//! Extended daemon HTTP routes partitioned by vertical domain slice.

mod chats_messages;
mod contacts_business;
mod social_groups;
mod v5_routes;

use axum::Router;
use axum::routing::{get, post};

use chats_messages::{
    handle_archive_chat, handle_clear_chat, handle_delete_chat, handle_delete_for_me,
    handle_lock_chat, handle_mark_chat_as_read, handle_mute_chat, handle_pin_chat,
    handle_send_contact, handle_send_location, handle_star_message,
};
use contacts_business::{
    handle_block_contact, handle_business_catalog, handle_business_collections,
    handle_business_order, handle_check_numbers, handle_list_blocked, handle_list_newsletters,
    handle_manage_newsletter, handle_profile_picture, handle_remove_contact, handle_save_contact,
    handle_update_profile,
};
use social_groups::{
    handle_create_event, handle_create_group, handle_group_description, handle_group_info,
    handle_group_invite_link, handle_group_participants, handle_group_requests,
    handle_group_subject, handle_leave_group, handle_poll_results, handle_post_status_media,
    handle_post_status_text, handle_respond_event, handle_revoke_status, handle_vote_poll,
};

use super::http_api::{ApiError, ApiState, check_api_chat_visible, check_api_write};
use crate::error::AppError;

pub fn mount_extended_routes(router: Router<ApiState>) -> Router<ApiState> {
    router
        // Block 2A: Chat & Message organization
        .route("/api/chat/archive", post(handle_archive_chat))
        .route("/api/chat/pin", post(handle_pin_chat))
        .route("/api/chat/mute", post(handle_mute_chat))
        .route("/api/chat/lock", post(handle_lock_chat))
        .route("/api/chat/mark-read", post(handle_mark_chat_as_read))
        .route("/api/chat/clear", post(handle_clear_chat))
        .route("/api/chat/delete", post(handle_delete_chat))
        .route("/api/message/star", post(handle_star_message))
        .route("/api/message/delete-for-me", post(handle_delete_for_me))
        // Block 2B: Statuses
        .route("/api/status/text", post(handle_post_status_text))
        .route("/api/status/media", post(handle_post_status_media))
        .route("/api/status/revoke", post(handle_revoke_status))
        // Block 2C: Polls & Events
        .route("/api/poll/vote", post(handle_vote_poll))
        .route("/api/poll/results", post(handle_poll_results))
        .route("/api/event/create", post(handle_create_event))
        .route("/api/event/respond", post(handle_respond_event))
        // Block 3: Groups
        .route("/api/group/info", post(handle_group_info))
        .route("/api/group/create", post(handle_create_group))
        .route("/api/group/subject", post(handle_group_subject))
        .route("/api/group/description", post(handle_group_description))
        .route("/api/group/participants", post(handle_group_participants))
        .route("/api/group/invite-link", post(handle_group_invite_link))
        .route("/api/group/requests", post(handle_group_requests))
        .route("/api/group/leave", post(handle_leave_group))
        // Block 3: Contacts, Blocking, Profile, Newsletters
        .route("/api/contact/save", post(handle_save_contact))
        .route("/api/contact/remove", post(handle_remove_contact))
        .route("/api/contacts/blocked", get(handle_list_blocked))
        .route("/api/contact/block", post(handle_block_contact))
        .route("/api/contacts/check-numbers", post(handle_check_numbers))
        .route("/api/profile/picture", post(handle_profile_picture))
        .route("/api/profile/update", post(handle_update_profile))
        .route("/api/newsletters", get(handle_list_newsletters))
        .route("/api/newsletter/manage", post(handle_manage_newsletter))
        // Block 3: Business
        .route("/api/business/catalog", post(handle_business_catalog))
        .route(
            "/api/business/collections",
            post(handle_business_collections),
        )
        .route("/api/business/order", post(handle_business_order))
        // Rich messaging: locations & contact cards
        .route("/api/send-location", post(handle_send_location))
        .route("/api/send-contact", post(handle_send_contact))
        .route(
            "/api/security/kill-switch",
            post(v5_routes::handle_kill_switch),
        )
        .route("/api/send-sticker", post(v5_routes::handle_send_sticker))
        .route("/api/call/reject", post(v5_routes::handle_reject_call))
        .route("/api/call/link", post(v5_routes::handle_create_call_link))
        .route("/api/labels", get(v5_routes::handle_list_labels))
        .route("/api/label/manage", post(v5_routes::handle_manage_label))
        .route("/api/chat/labels", post(v5_routes::handle_set_chat_labels))
        .route(
            "/api/group/settings",
            post(v5_routes::handle_group_settings),
        )
        .route(
            "/api/group/requests/handle",
            post(v5_routes::handle_group_requests_action),
        )
        .route("/api/group/join", post(v5_routes::handle_join_group))
        .route("/api/communities", get(v5_routes::handle_list_communities))
        .route(
            "/api/community/manage",
            post(v5_routes::handle_manage_community),
        )
        .route(
            "/api/newsletter/messages",
            post(v5_routes::handle_newsletter_messages),
        )
}

pub(super) fn check_write_global(state: &ApiState) -> Result<(), ApiError> {
    state
        .security
        .check_write_allowed(None)
        .map_err(ApiError::from)
}

pub(super) fn check_status_write_recipients(
    state: &ApiState,
    recipients: &[String],
) -> Result<(), ApiError> {
    check_write_global(state)?;
    let restricted =
        state.security.allowed_recipients.is_some() || state.security.allowed_chats.is_some();
    if restricted {
        if recipients.is_empty() {
            return Err(ApiError::App(AppError::Validation(
                "status broadcast to all contacts is blocked when --allow-recipients or --allow-chats is configured; specify explicit allowed recipients".to_string(),
            )));
        }
        for recipient in recipients {
            check_api_write(state, recipient)?;
            check_api_chat_visible(state, recipient)?;
        }
    }
    Ok(())
}

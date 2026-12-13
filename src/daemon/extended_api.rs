use std::time::Instant;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;

use super::http_api::{
    ApiError, ApiState, audit_http_mutation, check_api_chat_visible, check_api_read,
    check_api_write, verify_bearer,
};
use crate::domain::models::{
    ActionResult, BlockedContactInfo, BusinessPayload, GroupDetails, GroupMembershipRequestInfo,
    NewsletterSummary, PollResults, ProfilePictureInfo, SendResult,
};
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
}

fn check_write_global(state: &ApiState) -> Result<(), ApiError> {
    state
        .security
        .check_write_allowed(None)
        .map_err(ApiError::from)
}

fn check_status_write_recipients(state: &ApiState, recipients: &[String]) -> Result<(), ApiError> {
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

#[derive(Deserialize)]
struct ArchivePayload {
    chat_jid: String,
    archived: bool,
}

#[derive(Deserialize)]
struct PinPayload {
    chat_jid: String,
    pinned: bool,
}

#[derive(Deserialize)]
struct MutePayload {
    chat_jid: String,
    muted: bool,
    #[serde(default)]
    duration_seconds: Option<u64>,
}

#[derive(Deserialize)]
struct LockPayload {
    chat_jid: String,
    locked: bool,
}

#[derive(Deserialize)]
struct MarkChatReadPayload {
    chat_jid: String,
    read: bool,
}

#[derive(Deserialize)]
struct ClearChatPayload {
    chat_jid: String,
    #[serde(default)]
    delete_starred: bool,
    #[serde(default)]
    delete_media: bool,
}

#[derive(Deserialize)]
struct DeleteChatPayload {
    chat_jid: String,
    #[serde(default)]
    delete_media: bool,
}

#[derive(Deserialize)]
struct StarPayload {
    chat_jid: String,
    message_id: String,
    #[serde(default)]
    from_me: bool,
    #[serde(default)]
    sender_jid: Option<String>,
    starred: bool,
}

#[derive(Deserialize)]
struct DeleteForMePayload {
    chat_jid: String,
    message_id: String,
    #[serde(default)]
    from_me: bool,
    #[serde(default)]
    sender_jid: Option<String>,
}

#[derive(Deserialize)]
struct StatusTextPayload {
    text: String,
    #[serde(default)]
    background_argb: Option<u32>,
    #[serde(default)]
    recipients: Vec<String>,
}

#[derive(Deserialize)]
struct StatusMediaPayload {
    media_path: String,
    #[serde(default)]
    caption: Option<String>,
    #[serde(default)]
    recipients: Vec<String>,
}

#[derive(Deserialize)]
struct StatusRevokePayload {
    message_id: String,
    #[serde(default)]
    recipients: Vec<String>,
}

#[derive(Deserialize)]
struct VotePollPayload {
    chat_jid: String,
    poll_message_id: String,
    selected_options: Vec<String>,
}

#[derive(Deserialize)]
struct PollResultsPayload {
    chat_jid: String,
    poll_message_id: String,
}

#[derive(Deserialize)]
struct CreateEventPayload {
    chat_jid: String,
    name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    start_time: Option<i64>,
    #[serde(default)]
    end_time: Option<i64>,
    #[serde(default)]
    join_link: Option<String>,
    #[serde(default)]
    extra_guests_allowed: Option<bool>,
}

#[derive(Deserialize)]
struct RespondEventPayload {
    chat_jid: String,
    event_message_id: String,
    response: String,
    #[serde(default)]
    extra_guest_count: Option<i32>,
}

#[derive(Deserialize)]
struct GroupJidPayload {
    group_jid: String,
}

#[derive(Deserialize)]
struct CreateGroupPayload {
    subject: String,
    participants: Vec<String>,
}

#[derive(Deserialize)]
struct GroupSubjectPayload {
    group_jid: String,
    subject: String,
}

#[derive(Deserialize)]
struct GroupDescriptionPayload {
    group_jid: String,
    #[serde(default)]
    description: Option<String>,
}

#[derive(Deserialize)]
struct GroupParticipantsPayload {
    group_jid: String,
    action: String,
    participants: Vec<String>,
}

#[derive(Deserialize)]
struct GroupInviteLinkPayload {
    group_jid: String,
    #[serde(default)]
    reset: bool,
}

#[derive(Deserialize)]
struct SaveContactPayload {
    jid: String,
    #[serde(default)]
    full_name: Option<String>,
    #[serde(default)]
    first_name: Option<String>,
}

#[derive(Deserialize)]
struct JidPayload {
    jid: String,
}

#[derive(Deserialize)]
struct BlockPayload {
    jid: String,
    blocked: bool,
}

#[derive(Deserialize)]
struct ProfilePicturePayload {
    jid: String,
    #[serde(default)]
    full_resolution: bool,
}

#[derive(Deserialize)]
struct UpdateProfilePayload {
    #[serde(default)]
    push_name: Option<String>,
    #[serde(default)]
    status_text: Option<String>,
}

#[derive(Deserialize)]
struct ManageNewsletterPayload {
    newsletter_jid: String,
    action: String,
}

#[derive(Deserialize)]
struct BusinessListPayload {
    jid: String,
    #[serde(default = "default_biz_limit")]
    limit: u32,
    #[serde(default)]
    after: Option<String>,
}

fn default_biz_limit() -> u32 {
    20
}

#[derive(Deserialize)]
struct BusinessOrderPayload {
    jid: String,
    order_id: String,
    token: String,
}

#[derive(Deserialize)]
struct SendLocationPayload {
    recipient: String,
    latitude: f64,
    longitude: f64,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    address: Option<String>,
}

#[derive(Deserialize)]
struct SendContactPayload {
    recipient: String,
    display_name: String,
    phone_number: String,
    #[serde(default)]
    organization: Option<String>,
}

async fn handle_archive_chat(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<ArchivePayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.chat_jid.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &p.chat_jid)?;
        check_api_chat_visible(&state, &p.chat_jid)?;
        Ok(state.gateway.archive_chat(&p.chat_jid, p.archived).await?)
    }
    .await;
    audit_http_mutation(&state, &headers, "archive_chat", Some(&target), start, &res);
    Ok(Json(res?))
}

async fn handle_pin_chat(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<PinPayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.chat_jid.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &p.chat_jid)?;
        check_api_chat_visible(&state, &p.chat_jid)?;
        Ok(state.gateway.pin_chat(&p.chat_jid, p.pinned).await?)
    }
    .await;
    audit_http_mutation(&state, &headers, "pin_chat", Some(&target), start, &res);
    Ok(Json(res?))
}

async fn handle_mute_chat(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<MutePayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.chat_jid.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &p.chat_jid)?;
        check_api_chat_visible(&state, &p.chat_jid)?;
        Ok(state
            .gateway
            .mute_chat(&p.chat_jid, p.muted, p.duration_seconds)
            .await?)
    }
    .await;
    audit_http_mutation(&state, &headers, "mute_chat", Some(&target), start, &res);
    Ok(Json(res?))
}

async fn handle_lock_chat(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<LockPayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.chat_jid.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &p.chat_jid)?;
        if !state.chat_lock.is_unlocked()
            && (!p.locked
                || state
                    .store
                    .as_ref()
                    .and_then(|s| s.is_chat_locked(&p.chat_jid).ok())
                    .unwrap_or(false))
        {
            return Err(ApiError::App(AppError::NotFound(format!(
                "chat '{}' not found",
                p.chat_jid
            ))));
        }
        Ok(state.gateway.lock_chat(&p.chat_jid, p.locked).await?)
    }
    .await;
    audit_http_mutation(&state, &headers, "lock_chat", Some(&target), start, &res);
    Ok(Json(res?))
}

async fn handle_mark_chat_as_read(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<MarkChatReadPayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.chat_jid.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &p.chat_jid)?;
        check_api_chat_visible(&state, &p.chat_jid)?;
        Ok(state.gateway.mark_chat_as_read(&p.chat_jid, p.read).await?)
    }
    .await;
    audit_http_mutation(
        &state,
        &headers,
        "mark_chat_as_read",
        Some(&target),
        start,
        &res,
    );
    Ok(Json(res?))
}

async fn handle_clear_chat(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<ClearChatPayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.chat_jid.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &p.chat_jid)?;
        check_api_chat_visible(&state, &p.chat_jid)?;
        Ok(state
            .gateway
            .clear_chat(&p.chat_jid, p.delete_starred, p.delete_media)
            .await?)
    }
    .await;
    audit_http_mutation(&state, &headers, "clear_chat", Some(&target), start, &res);
    Ok(Json(res?))
}

async fn handle_delete_chat(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<DeleteChatPayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.chat_jid.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &p.chat_jid)?;
        check_api_chat_visible(&state, &p.chat_jid)?;
        Ok(state
            .gateway
            .delete_chat(&p.chat_jid, p.delete_media)
            .await?)
    }
    .await;
    audit_http_mutation(&state, &headers, "delete_chat", Some(&target), start, &res);
    Ok(Json(res?))
}

async fn handle_star_message(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<StarPayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.chat_jid.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &p.chat_jid)?;
        check_api_chat_visible(&state, &p.chat_jid)?;
        Ok(state
            .gateway
            .star_message(
                &p.chat_jid,
                &p.message_id,
                p.from_me,
                p.sender_jid.as_deref(),
                p.starred,
            )
            .await?)
    }
    .await;
    audit_http_mutation(&state, &headers, "star_message", Some(&target), start, &res);
    Ok(Json(res?))
}

async fn handle_delete_for_me(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<DeleteForMePayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.chat_jid.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &p.chat_jid)?;
        check_api_chat_visible(&state, &p.chat_jid)?;
        Ok(state
            .gateway
            .delete_message_for_me(
                &p.chat_jid,
                &p.message_id,
                p.from_me,
                p.sender_jid.as_deref(),
            )
            .await?)
    }
    .await;
    audit_http_mutation(
        &state,
        &headers,
        "delete_message_for_me",
        Some(&target),
        start,
        &res,
    );
    Ok(Json(res?))
}

async fn handle_post_status_text(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<StatusTextPayload>,
) -> Result<Json<SendResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let res: Result<_, ApiError> = async {
        check_status_write_recipients(&state, &p.recipients)?;
        state.security.check_outbound_rate_limit()?;
        Ok(state
            .gateway
            .post_status_text(&p.text, p.background_argb, &p.recipients)
            .await?)
    }
    .await;
    audit_http_mutation(
        &state,
        &headers,
        "post_status",
        Some("status@broadcast"),
        start,
        &res,
    );
    Ok(Json(res?))
}

async fn handle_post_status_media(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<StatusMediaPayload>,
) -> Result<Json<SendResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let res: Result<_, ApiError> = async {
        check_status_write_recipients(&state, &p.recipients)?;
        state.security.check_outbound_rate_limit()?;
        let safe_path = state.security.check_send_file_allowed(&p.media_path)?;
        Ok(state
            .gateway
            .post_status_media(
                &safe_path.to_string_lossy(),
                p.caption.as_deref(),
                &p.recipients,
            )
            .await?)
    }
    .await;
    audit_http_mutation(
        &state,
        &headers,
        "post_status",
        Some("status@broadcast"),
        start,
        &res,
    );
    Ok(Json(res?))
}

async fn handle_revoke_status(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<StatusRevokePayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let res: Result<_, ApiError> = async {
        check_status_write_recipients(&state, &p.recipients)?;
        Ok(state
            .gateway
            .revoke_status(&p.message_id, &p.recipients)
            .await?)
    }
    .await;
    audit_http_mutation(
        &state,
        &headers,
        "revoke_status",
        Some("status@broadcast"),
        start,
        &res,
    );
    Ok(Json(res?))
}

async fn handle_vote_poll(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<VotePollPayload>,
) -> Result<Json<SendResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.chat_jid.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &p.chat_jid)?;
        check_api_chat_visible(&state, &p.chat_jid)?;
        Ok(state
            .gateway
            .vote_poll(&p.chat_jid, &p.poll_message_id, &p.selected_options)
            .await?)
    }
    .await;
    audit_http_mutation(&state, &headers, "vote_poll", Some(&target), start, &res);
    Ok(Json(res?))
}

async fn handle_poll_results(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<PollResultsPayload>,
) -> Result<Json<PollResults>, ApiError> {
    verify_bearer(&state, &headers)?;
    check_api_read(&state, &p.chat_jid)?;
    check_api_chat_visible(&state, &p.chat_jid)?;
    Ok(Json(
        state
            .gateway
            .get_poll_results(&p.chat_jid, &p.poll_message_id)
            .await?,
    ))
}

async fn handle_create_event(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<CreateEventPayload>,
) -> Result<Json<SendResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.chat_jid.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &p.chat_jid)?;
        check_api_chat_visible(&state, &p.chat_jid)?;
        Ok(state
            .gateway
            .create_event(
                &p.chat_jid,
                &p.name,
                p.description.as_deref(),
                p.start_time,
                p.end_time,
                p.join_link.as_deref(),
                p.extra_guests_allowed,
            )
            .await?)
    }
    .await;
    audit_http_mutation(&state, &headers, "create_event", Some(&target), start, &res);
    Ok(Json(res?))
}

async fn handle_respond_event(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<RespondEventPayload>,
) -> Result<Json<SendResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.chat_jid.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &p.chat_jid)?;
        check_api_chat_visible(&state, &p.chat_jid)?;
        Ok(state
            .gateway
            .respond_event(
                &p.chat_jid,
                &p.event_message_id,
                &p.response,
                p.extra_guest_count,
            )
            .await?)
    }
    .await;
    audit_http_mutation(
        &state,
        &headers,
        "respond_event",
        Some(&target),
        start,
        &res,
    );
    Ok(Json(res?))
}

async fn handle_group_info(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<GroupJidPayload>,
) -> Result<Json<GroupDetails>, ApiError> {
    verify_bearer(&state, &headers)?;
    check_api_read(&state, &p.group_jid)?;
    check_api_chat_visible(&state, &p.group_jid)?;
    Ok(Json(state.gateway.get_group_info(&p.group_jid).await?))
}

async fn handle_create_group(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<CreateGroupPayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let res: Result<_, ApiError> = async {
        check_write_global(&state)?;
        Ok(state
            .gateway
            .create_group(&p.subject, &p.participants)
            .await?)
    }
    .await;
    audit_http_mutation(&state, &headers, "create_group", None, start, &res);
    Ok(Json(res?))
}

async fn handle_group_subject(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<GroupSubjectPayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.group_jid.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &p.group_jid)?;
        check_api_chat_visible(&state, &p.group_jid)?;
        Ok(state
            .gateway
            .update_group_subject(&p.group_jid, &p.subject)
            .await?)
    }
    .await;
    audit_http_mutation(
        &state,
        &headers,
        "update_group_subject",
        Some(&target),
        start,
        &res,
    );
    Ok(Json(res?))
}

async fn handle_group_description(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<GroupDescriptionPayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.group_jid.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &p.group_jid)?;
        check_api_chat_visible(&state, &p.group_jid)?;
        Ok(state
            .gateway
            .update_group_description(&p.group_jid, p.description.as_deref())
            .await?)
    }
    .await;
    audit_http_mutation(
        &state,
        &headers,
        "update_group_description",
        Some(&target),
        start,
        &res,
    );
    Ok(Json(res?))
}

async fn handle_group_participants(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<GroupParticipantsPayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.group_jid.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &p.group_jid)?;
        check_api_chat_visible(&state, &p.group_jid)?;
        Ok(state
            .gateway
            .manage_group_participants(&p.group_jid, &p.action, &p.participants)
            .await?)
    }
    .await;
    audit_http_mutation(
        &state,
        &headers,
        "manage_group_participants",
        Some(&target),
        start,
        &res,
    );
    Ok(Json(res?))
}

async fn handle_group_invite_link(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<GroupInviteLinkPayload>,
) -> Result<Json<ActionResult>, ApiError> {
    verify_bearer(&state, &headers)?;
    if p.reset {
        check_api_write(&state, &p.group_jid)?;
    } else {
        check_api_read(&state, &p.group_jid)?;
    }
    check_api_chat_visible(&state, &p.group_jid)?;
    Ok(Json(
        state
            .gateway
            .get_group_invite_link(&p.group_jid, p.reset)
            .await?,
    ))
}

async fn handle_group_requests(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<GroupJidPayload>,
) -> Result<Json<Vec<GroupMembershipRequestInfo>>, ApiError> {
    verify_bearer(&state, &headers)?;
    check_api_read(&state, &p.group_jid)?;
    check_api_chat_visible(&state, &p.group_jid)?;
    Ok(Json(
        state
            .gateway
            .get_group_membership_requests(&p.group_jid)
            .await?,
    ))
}

async fn handle_leave_group(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<GroupJidPayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.group_jid.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &p.group_jid)?;
        check_api_chat_visible(&state, &p.group_jid)?;
        Ok(state.gateway.leave_group(&p.group_jid).await?)
    }
    .await;
    audit_http_mutation(&state, &headers, "leave_group", Some(&target), start, &res);
    Ok(Json(res?))
}

async fn handle_save_contact(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<SaveContactPayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.jid.clone();
    let res: Result<_, ApiError> = async {
        check_write_global(&state)?;
        Ok(state
            .gateway
            .save_contact(&p.jid, p.full_name.as_deref(), p.first_name.as_deref())
            .await?)
    }
    .await;
    audit_http_mutation(&state, &headers, "save_contact", Some(&target), start, &res);
    Ok(Json(res?))
}

async fn handle_remove_contact(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<JidPayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.jid.clone();
    let res: Result<_, ApiError> = async {
        check_write_global(&state)?;
        Ok(state.gateway.remove_contact(&p.jid).await?)
    }
    .await;
    audit_http_mutation(
        &state,
        &headers,
        "remove_contact",
        Some(&target),
        start,
        &res,
    );
    Ok(Json(res?))
}

async fn handle_list_blocked(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<BlockedContactInfo>>, ApiError> {
    verify_bearer(&state, &headers)?;
    Ok(Json(state.gateway.list_blocked_contacts().await?))
}

async fn handle_block_contact(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<BlockPayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.jid.clone();
    let res: Result<_, ApiError> = async {
        check_write_global(&state)?;
        Ok(state.gateway.set_contact_blocked(&p.jid, p.blocked).await?)
    }
    .await;
    audit_http_mutation(
        &state,
        &headers,
        "set_contact_blocked",
        Some(&target),
        start,
        &res,
    );
    Ok(Json(res?))
}

async fn handle_profile_picture(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<ProfilePicturePayload>,
) -> Result<Json<ProfilePictureInfo>, ApiError> {
    verify_bearer(&state, &headers)?;
    check_api_read(&state, &p.jid)?;
    check_api_chat_visible(&state, &p.jid)?;
    Ok(Json(
        state
            .gateway
            .get_profile_picture(&p.jid, p.full_resolution)
            .await?,
    ))
}

async fn handle_update_profile(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<UpdateProfilePayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let res: Result<_, ApiError> = async {
        check_write_global(&state)?;
        Ok(state
            .gateway
            .update_profile(p.push_name.as_deref(), p.status_text.as_deref())
            .await?)
    }
    .await;
    audit_http_mutation(&state, &headers, "update_profile", None, start, &res);
    Ok(Json(res?))
}

async fn handle_list_newsletters(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<NewsletterSummary>>, ApiError> {
    verify_bearer(&state, &headers)?;
    Ok(Json(state.gateway.list_newsletters().await?))
}

async fn handle_manage_newsletter(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<ManageNewsletterPayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.newsletter_jid.clone();
    let res: Result<_, ApiError> = async {
        check_write_global(&state)?;
        Ok(state
            .gateway
            .manage_newsletter(&p.newsletter_jid, &p.action)
            .await?)
    }
    .await;
    audit_http_mutation(
        &state,
        &headers,
        "manage_newsletter",
        Some(&target),
        start,
        &res,
    );
    Ok(Json(res?))
}

async fn handle_business_catalog(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<BusinessListPayload>,
) -> Result<Json<BusinessPayload>, ApiError> {
    verify_bearer(&state, &headers)?;
    Ok(Json(
        state
            .gateway
            .get_business_catalog(&p.jid, p.limit, p.after.as_deref())
            .await?,
    ))
}

async fn handle_business_collections(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<BusinessListPayload>,
) -> Result<Json<BusinessPayload>, ApiError> {
    verify_bearer(&state, &headers)?;
    Ok(Json(
        state
            .gateway
            .get_business_collections(&p.jid, p.limit, p.after.as_deref())
            .await?,
    ))
}

async fn handle_business_order(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<BusinessOrderPayload>,
) -> Result<Json<BusinessPayload>, ApiError> {
    verify_bearer(&state, &headers)?;
    Ok(Json(
        state
            .gateway
            .get_business_order(&p.jid, &p.order_id, &p.token)
            .await?,
    ))
}

async fn handle_send_location(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<SendLocationPayload>,
) -> Result<Json<SendResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.recipient.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &p.recipient)?;
        check_api_chat_visible(&state, &p.recipient)?;
        state.security.check_outbound_rate_limit()?;
        Ok(state
            .gateway
            .send_location(
                &p.recipient,
                p.latitude,
                p.longitude,
                p.name.as_deref(),
                p.address.as_deref(),
            )
            .await?)
    }
    .await;
    audit_http_mutation(
        &state,
        &headers,
        "send_location",
        Some(&target),
        start,
        &res,
    );
    Ok(Json(res?))
}

async fn handle_send_contact(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<SendContactPayload>,
) -> Result<Json<SendResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.recipient.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &p.recipient)?;
        check_api_chat_visible(&state, &p.recipient)?;
        state.security.check_outbound_rate_limit()?;
        Ok(state
            .gateway
            .send_contact(
                &p.recipient,
                &p.display_name,
                &p.phone_number,
                p.organization.as_deref(),
            )
            .await?)
    }
    .await;
    audit_http_mutation(&state, &headers, "send_contact", Some(&target), start, &res);
    Ok(Json(res?))
}

use std::time::Instant;

use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use serde::Deserialize;

use crate::domain::models::{
    ActionResult, GroupDetails, GroupMembershipRequestInfo, PollResults, SendResult,
};

use super::{check_status_write_recipients, check_write_global};
use crate::daemon::http_api::{
    ApiError, ApiState, audit_http_mutation, check_api_chat_visible, check_api_read,
    check_api_write, verify_bearer,
};

#[derive(Deserialize)]
pub(super) struct StatusTextPayload {
    text: String,
    #[serde(default)]
    background_argb: Option<u32>,
    #[serde(default)]
    recipients: Vec<String>,
}

#[derive(Deserialize)]
pub(super) struct StatusMediaPayload {
    media_path: String,
    #[serde(default)]
    caption: Option<String>,
    #[serde(default)]
    recipients: Vec<String>,
}

#[derive(Deserialize)]
pub(super) struct StatusRevokePayload {
    message_id: String,
    #[serde(default)]
    recipients: Vec<String>,
}

#[derive(Deserialize)]
pub(super) struct VotePollPayload {
    chat_jid: String,
    poll_message_id: String,
    selected_options: Vec<String>,
}

#[derive(Deserialize)]
pub(super) struct PollResultsPayload {
    chat_jid: String,
    poll_message_id: String,
}

#[derive(Deserialize)]
pub(super) struct CreateEventPayload {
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
pub(super) struct RespondEventPayload {
    chat_jid: String,
    event_message_id: String,
    response: String,
    #[serde(default)]
    extra_guest_count: Option<i32>,
}

#[derive(Deserialize)]
pub(super) struct GroupJidPayload {
    group_jid: String,
}

#[derive(Deserialize)]
pub(super) struct CreateGroupPayload {
    subject: String,
    participants: Vec<String>,
}

#[derive(Deserialize)]
pub(super) struct GroupSubjectPayload {
    group_jid: String,
    subject: String,
}

#[derive(Deserialize)]
pub(super) struct GroupDescriptionPayload {
    group_jid: String,
    #[serde(default)]
    description: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct GroupParticipantsPayload {
    group_jid: String,
    action: String,
    participants: Vec<String>,
}

#[derive(Deserialize)]
pub(super) struct GroupInviteLinkPayload {
    group_jid: String,
    #[serde(default)]
    reset: bool,
}

pub(super) async fn handle_post_status_text(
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

pub(super) async fn handle_post_status_media(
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

pub(super) async fn handle_revoke_status(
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

pub(super) async fn handle_vote_poll(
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

pub(super) async fn handle_poll_results(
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

pub(super) async fn handle_create_event(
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

pub(super) async fn handle_respond_event(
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

pub(super) async fn handle_group_info(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<GroupJidPayload>,
) -> Result<Json<GroupDetails>, ApiError> {
    verify_bearer(&state, &headers)?;
    check_api_read(&state, &p.group_jid)?;
    check_api_chat_visible(&state, &p.group_jid)?;
    Ok(Json(state.gateway.get_group_info(&p.group_jid).await?))
}

pub(super) async fn handle_create_group(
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

pub(super) async fn handle_group_subject(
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

pub(super) async fn handle_group_description(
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

pub(super) async fn handle_group_participants(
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

pub(super) async fn handle_group_invite_link(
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

pub(super) async fn handle_group_requests(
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

pub(super) async fn handle_leave_group(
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

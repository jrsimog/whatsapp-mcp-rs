use std::time::Instant;

use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use serde::Deserialize;

use crate::domain::models::{ActionResult, SendResult};
use crate::error::AppError;

use crate::daemon::http_api::{
    ApiError, ApiState, audit_http_mutation, check_api_chat_visible, check_api_write, verify_bearer,
};

#[derive(Deserialize)]
pub(super) struct ArchivePayload {
    chat_jid: String,
    archived: bool,
}

#[derive(Deserialize)]
pub(super) struct PinPayload {
    chat_jid: String,
    pinned: bool,
}

#[derive(Deserialize)]
pub(super) struct MutePayload {
    chat_jid: String,
    muted: bool,
    #[serde(default)]
    duration_seconds: Option<u64>,
}

#[derive(Deserialize)]
pub(super) struct LockPayload {
    chat_jid: String,
    locked: bool,
}

#[derive(Deserialize)]
pub(super) struct MarkChatReadPayload {
    chat_jid: String,
    read: bool,
}

#[derive(Deserialize)]
pub(super) struct ClearChatPayload {
    chat_jid: String,
    #[serde(default)]
    delete_starred: bool,
    #[serde(default)]
    delete_media: bool,
}

#[derive(Deserialize)]
pub(super) struct DeleteChatPayload {
    chat_jid: String,
    #[serde(default)]
    delete_media: bool,
}

#[derive(Deserialize)]
pub(super) struct StarPayload {
    chat_jid: String,
    message_id: String,
    #[serde(default)]
    from_me: bool,
    #[serde(default)]
    sender_jid: Option<String>,
    starred: bool,
}

#[derive(Deserialize)]
pub(super) struct DeleteForMePayload {
    chat_jid: String,
    message_id: String,
    #[serde(default)]
    from_me: bool,
    #[serde(default)]
    sender_jid: Option<String>,
}

#[derive(Deserialize)]

pub(super) struct SendLocationPayload {
    recipient: String,
    latitude: f64,
    longitude: f64,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    address: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct SendContactPayload {
    recipient: String,
    display_name: String,
    phone_number: String,
    #[serde(default)]
    organization: Option<String>,
}

pub(super) async fn handle_archive_chat(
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

pub(super) async fn handle_pin_chat(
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

pub(super) async fn handle_mute_chat(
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

pub(super) async fn handle_lock_chat(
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

pub(super) async fn handle_mark_chat_as_read(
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

pub(super) async fn handle_clear_chat(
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

pub(super) async fn handle_delete_chat(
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

pub(super) async fn handle_star_message(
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

pub(super) async fn handle_delete_for_me(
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

pub(super) async fn handle_send_location(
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

pub(super) async fn handle_send_contact(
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

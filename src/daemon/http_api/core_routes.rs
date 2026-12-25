mod send_routes;

use std::time::Instant;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::IntoResponse;

use super::payloads::{
    DeletePayload, DownloadPayload, EditPayload, FetchHistoryPayload, MarkReadPayload,
    ReactPayload, RelinkPayload, StatsQuery, UpdateApplyPayload, UpdateCheckPayload,
};
use super::{
    ApiError, ApiState, audit_http_mutation, check_api_chat_visible, check_api_read,
    check_api_write, is_chat_visible_and_allowed, verify_bearer,
};
use crate::error::AppError;

pub(super) use send_routes::{handle_forward, handle_send, handle_send_audio, handle_send_poll};

pub(super) async fn handle_health(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    verify_bearer(&state, &headers)?;
    let mut health = state.gateway.health().await?;
    if health.outbound_safety.is_none() {
        health.outbound_safety = Some(state.security.outbound_safety_status());
    }
    Ok(Json(health))
}

pub(super) async fn handle_stats(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Query(query): Query<StatsQuery>,
) -> Result<impl IntoResponse, ApiError> {
    verify_bearer(&state, &headers)?;
    let stats = state.gateway.usage_stats(query.window_hours).await?;
    Ok(Json(stats))
}

pub(super) async fn handle_auth_relink(
    State(state): State<ApiState>,
    headers: HeaderMap,
    payload: Option<Json<RelinkPayload>>,
) -> Result<Json<crate::domain::models::RelinkStatus>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    if state.security.read_only {
        return Err(ApiError::App(AppError::Validation(
            "relink_session is disabled in --read-only mode".to_string(),
        )));
    }
    let p = payload.map(|Json(v)| v).unwrap_or_default();
    let res: Result<_, ApiError> = async {
        Ok(state
            .gateway
            .trigger_relink(p.wait_seconds.min(180), p.open_browser)
            .await?)
    }
    .await;
    audit_http_mutation(&state, &headers, "relink_session", None, start, &res);
    Ok(Json(res?))
}

pub(super) async fn handle_update_check(
    State(state): State<ApiState>,
    headers: HeaderMap,
    payload: Option<Json<UpdateCheckPayload>>,
) -> Result<impl IntoResponse, ApiError> {
    verify_bearer(&state, &headers)?;
    let p = payload.map(|Json(v)| v).unwrap_or_default();
    let status = state
        .gateway
        .check_update(p.background)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(status))
}

pub(super) async fn handle_update_apply(
    State(state): State<ApiState>,
    headers: HeaderMap,
    payload: Option<Json<UpdateApplyPayload>>,
) -> Result<impl IntoResponse, ApiError> {
    verify_bearer(&state, &headers)?;
    if state.security.read_only {
        return Err(ApiError::App(AppError::Validation(
            "apply_update is disabled in --read-only mode".to_string(),
        )));
    }
    let start = Instant::now();
    let p = payload.map(|Json(v)| v).unwrap_or_default();
    let res = state
        .gateway
        .apply_update(p.confirm_restart)
        .await
        .map_err(ApiError::from);
    audit_http_mutation(&state, &headers, "apply_update", None, start, &res);
    Ok(Json(res?))
}

pub(super) async fn handle_list_groups(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    verify_bearer(&state, &headers)?;
    let mut groups = state.gateway.list_groups().await?;
    groups.retain(|g| is_chat_visible_and_allowed(&state, &g.jid));
    Ok(Json(groups))
}

pub(super) async fn handle_download(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<DownloadPayload>,
) -> Result<impl IntoResponse, ApiError> {
    verify_bearer(&state, &headers)?;
    check_api_read(&state, &payload.chat_jid)?;
    check_api_chat_visible(&state, &payload.chat_jid)?;
    let result = state
        .gateway
        .download_media(&payload.message_id, &payload.chat_jid, payload.transcribe)
        .await?;
    Ok(Json(result))
}

pub(super) async fn handle_react(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<ReactPayload>,
) -> Result<impl IntoResponse, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = payload.chat_jid.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &payload.chat_jid)?;
        check_api_chat_visible(&state, &payload.chat_jid)?;
        Ok(state
            .gateway
            .react_message(
                &payload.chat_jid,
                &payload.message_id,
                &payload.emoji,
                payload.sender_jid.as_deref(),
                payload.from_me,
            )
            .await?)
    }
    .await;
    audit_http_mutation(
        &state,
        &headers,
        "react_message",
        Some(&target),
        start,
        &res,
    );
    Ok(Json(res?))
}

pub(super) async fn handle_edit(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<EditPayload>,
) -> Result<impl IntoResponse, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = payload.chat_jid.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &payload.chat_jid)?;
        check_api_chat_visible(&state, &payload.chat_jid)?;
        Ok(state
            .gateway
            .edit_message(&payload.chat_jid, &payload.message_id, &payload.new_text)
            .await?)
    }
    .await;
    audit_http_mutation(&state, &headers, "edit_message", Some(&target), start, &res);
    Ok(Json(res?))
}

pub(super) async fn handle_delete(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<DeletePayload>,
) -> Result<impl IntoResponse, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = payload.chat_jid.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &payload.chat_jid)?;
        check_api_chat_visible(&state, &payload.chat_jid)?;
        Ok(state
            .gateway
            .delete_message(
                &payload.chat_jid,
                &payload.message_id,
                payload.admin_sender_jid.as_deref(),
            )
            .await?)
    }
    .await;
    audit_http_mutation(
        &state,
        &headers,
        "delete_message",
        Some(&target),
        start,
        &res,
    );
    Ok(Json(res?))
}

pub(super) async fn handle_mark_read(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<MarkReadPayload>,
) -> Result<impl IntoResponse, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = payload.chat_jid.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &payload.chat_jid)?;
        check_api_chat_visible(&state, &payload.chat_jid)?;
        Ok(state
            .gateway
            .mark_read(
                &payload.chat_jid,
                &payload.message_ids,
                payload.sender_jid.as_deref(),
            )
            .await?)
    }
    .await;
    audit_http_mutation(&state, &headers, "mark_read", Some(&target), start, &res);
    Ok(Json(res?))
}

pub(super) async fn handle_fetch_history(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<FetchHistoryPayload>,
) -> Result<impl IntoResponse, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = payload.chat_jid.clone();
    let res: Result<_, ApiError> = async {
        if state.security.read_only {
            return Err(ApiError::App(AppError::Validation(
                "fetch_history is disabled in --read-only mode".to_string(),
            )));
        }
        check_api_read(&state, &payload.chat_jid)?;
        check_api_chat_visible(&state, &payload.chat_jid)?;
        Ok(state
            .gateway
            .fetch_history(&payload.chat_jid, payload.count)
            .await?)
    }
    .await;
    audit_http_mutation(
        &state,
        &headers,
        "fetch_history",
        Some(&target),
        start,
        &res,
    );
    Ok(Json(res?))
}

use std::time::Instant;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::IntoResponse;

use super::payloads::{
    DeletePayload, DownloadPayload, EditPayload, FetchHistoryPayload, ForwardPayload,
    MarkReadPayload, ReactPayload, RelinkPayload, SendAudioPayload, SendPayload, SendPollPayload,
    StatsQuery, UpdateApplyPayload, UpdateCheckPayload,
};
use super::{
    ApiError, ApiState, audit_http_mutation, check_api_chat_visible, check_api_read,
    check_api_write, resolve_candidates, verify_bearer, verify_reply_quote_on_api,
};
use crate::error::AppError;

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
    if state.security.allowed_chats.is_some() {
        groups.retain(|g| {
            let candidates = resolve_candidates(&state, &g.jid);
            state.security.is_any_chat_allowed(&candidates)
        });
    }
    if !state.chat_lock.is_unlocked()
        && let Some(ref store) = state.store
    {
        groups.retain(|g| !store.is_chat_locked(&g.jid).unwrap_or(false));
    }
    Ok(Json(groups))
}

pub(super) async fn handle_send(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<SendPayload>,
) -> Result<impl IntoResponse, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let has_media = payload
        .media_path
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let tool_name = if has_media {
        "send_file"
    } else {
        "send_message"
    };
    let target = payload.recipient.clone();

    let res: Result<_, ApiError> = async {
        check_api_write(&state, &payload.recipient)?;
        check_api_chat_visible(&state, &payload.recipient)?;
        verify_reply_quote_on_api(
            &state,
            &payload.recipient,
            payload.reply_to_message_id.as_deref(),
        )?;

        let media_path = payload
            .media_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let message = payload
            .message
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        match (media_path, message) {
            (Some(path), caption) => {
                let canon = state.security.check_send_file_allowed(path)?;
                let safe = canon.to_string_lossy().to_string();
                let dedup_key = format!(
                    "{}|{}|{}|{}",
                    safe,
                    caption.unwrap_or(""),
                    payload.as_document,
                    payload.view_once
                );
                let in_flight = state.security.begin_outbound_mutation(
                    tool_name,
                    &payload.recipient,
                    &dedup_key,
                )?;
                let permit = state.security.reserve_outbound_send()?;
                if let Some(jitter) = state.security.compute_send_jitter() {
                    tokio::time::sleep(jitter).await;
                }
                match state
                    .gateway
                    .send_file_with_options(
                        &payload.recipient,
                        &safe,
                        caption,
                        payload.reply_to_message_id.as_deref(),
                        payload.as_document,
                        payload.view_once,
                    )
                    .await
                {
                    Ok(out) => {
                        permit.mark_succeeded();
                        in_flight.mark_committed();
                        Ok(out)
                    }
                    Err(err) => {
                        if matches!(err, AppError::Gateway(_) | AppError::Protocol(_)) {
                            permit.mark_gateway_failure();
                        }
                        Err(err.into())
                    }
                }
            }
            (None, Some(text)) => {
                let mentions = payload.mentions.unwrap_or_default();
                let in_flight =
                    state
                        .security
                        .begin_outbound_mutation(tool_name, &payload.recipient, text)?;
                let permit = state.security.reserve_outbound_send()?;
                if let Some(jitter) = state.security.compute_send_jitter() {
                    tokio::time::sleep(jitter).await;
                }
                match state
                    .gateway
                    .send_text(
                        &payload.recipient,
                        text,
                        payload.reply_to_message_id.as_deref(),
                        &mentions,
                        payload.typing_seconds,
                    )
                    .await
                {
                    Ok(out) => {
                        permit.mark_succeeded();
                        in_flight.mark_committed();
                        Ok(out)
                    }
                    Err(err) => {
                        if matches!(err, AppError::Gateway(_) | AppError::Protocol(_)) {
                            permit.mark_gateway_failure();
                        }
                        Err(err.into())
                    }
                }
            }
            (None, None) => Err(AppError::Validation(
                "either 'message' or 'media_path' must be provided".to_string(),
            )
            .into()),
        }
    }
    .await;

    audit_http_mutation(&state, &headers, tool_name, Some(&target), start, &res);
    Ok(Json(res?))
}

pub(super) async fn handle_send_audio(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<SendAudioPayload>,
) -> Result<impl IntoResponse, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = payload.recipient.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &payload.recipient)?;
        check_api_chat_visible(&state, &payload.recipient)?;
        verify_reply_quote_on_api(
            &state,
            &payload.recipient,
            payload.reply_to_message_id.as_deref(),
        )?;
        let canon = state
            .security
            .check_send_file_allowed(&payload.media_path)?;
        let safe = canon.to_string_lossy().to_string();
        let permit = state.security.reserve_outbound_send()?;
        if let Some(jitter) = state.security.compute_send_jitter() {
            tokio::time::sleep(jitter).await;
        }
        match state
            .gateway
            .send_audio_with_options(
                &payload.recipient,
                &safe,
                payload.reply_to_message_id.as_deref(),
                payload.view_once,
            )
            .await
        {
            Ok(out) => {
                permit.mark_succeeded();
                Ok(out)
            }
            Err(err) => {
                if matches!(err, AppError::Gateway(_) | AppError::Protocol(_)) {
                    permit.mark_gateway_failure();
                }
                Err(err.into())
            }
        }
    }
    .await;
    audit_http_mutation(
        &state,
        &headers,
        "send_audio_message",
        Some(&target),
        start,
        &res,
    );
    Ok(Json(res?))
}

pub(super) async fn handle_send_poll(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<SendPollPayload>,
) -> Result<impl IntoResponse, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = payload.recipient.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &payload.recipient)?;
        check_api_chat_visible(&state, &payload.recipient)?;
        state.security.check_outbound_rate_limit()?;
        Ok(state
            .gateway
            .send_poll(
                &payload.recipient,
                &payload.question,
                &payload.options,
                payload.selectable_count,
            )
            .await?)
    }
    .await;
    audit_http_mutation(&state, &headers, "send_poll", Some(&target), start, &res);
    Ok(Json(res?))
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

pub(super) async fn handle_forward(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<ForwardPayload>,
) -> Result<impl IntoResponse, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = payload.target_recipient.clone();
    let res: Result<_, ApiError> = async {
        check_api_read(&state, &payload.source_chat_jid)?;
        check_api_chat_visible(&state, &payload.source_chat_jid)?;
        check_api_write(&state, &payload.target_recipient)?;
        check_api_chat_visible(&state, &payload.target_recipient)?;
        state.security.check_outbound_rate_limit()?;
        Ok(state
            .gateway
            .forward_message(
                &payload.source_chat_jid,
                &payload.message_id,
                &payload.target_recipient,
            )
            .await?)
    }
    .await;
    audit_http_mutation(
        &state,
        &headers,
        "forward_message",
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

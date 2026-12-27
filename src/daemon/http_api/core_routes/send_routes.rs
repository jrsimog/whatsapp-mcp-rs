//! Outbound send handlers sharing the unified safety, jitter, and post-jitter re-check pipeline.

use std::time::Instant;

use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::IntoResponse;

use super::super::payloads::{ForwardPayload, SendAudioPayload, SendPayload, SendPollPayload};
use super::super::{
    ApiError, ApiState, audit_http_mutation, check_api_chat_visible, check_api_read,
    check_api_write, run_outbound_send, verify_bearer, verify_reply_quote_on_api,
};
use crate::domain::models::SendResult;
use crate::error::AppError;

pub(in crate::daemon::http_api) async fn handle_send(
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

    let res: Result<SendResult, ApiError> = async {
        check_api_write(&state, &payload.recipient)?;
        check_api_chat_visible(&state, &payload.recipient)?;
        verify_reply_quote_on_api(
            &state,
            &payload.recipient,
            payload.reply_to_message_id.as_deref(),
        )?;
        dispatch_send_payload(&state, tool_name, &payload).await
    }
    .await;

    audit_http_mutation(&state, &headers, tool_name, Some(&target), start, &res);
    Ok(Json(res?))
}

async fn dispatch_send_payload(
    state: &ApiState,
    tool_name: &str,
    payload: &SendPayload,
) -> Result<SendResult, ApiError> {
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
        (Some(path), caption) => send_file_branch(state, tool_name, payload, path, caption).await,
        (None, Some(text)) => send_text_branch(state, tool_name, payload, text).await,
        (None, None) => Err(AppError::Validation(
            "either 'message' or 'media_path' must be provided".to_string(),
        )
        .into()),
    }
}

async fn send_file_branch(
    state: &ApiState,
    tool_name: &str,
    payload: &SendPayload,
    path: &str,
    caption: Option<&str>,
) -> Result<SendResult, ApiError> {
    let canon = state.security.check_send_file_allowed(path)?;
    let safe = canon.to_string_lossy().to_string();
    let dedup_key = format!(
        "{}|{}|{}|{}",
        safe,
        caption.unwrap_or(""),
        payload.as_document,
        payload.view_once
    );
    let reply_to = payload.reply_to_message_id.as_deref();
    run_outbound_send(
        state,
        tool_name,
        &payload.recipient,
        &dedup_key,
        || verify_reply_quote_on_api(state, &payload.recipient, reply_to),
        || {
            state.gateway.send_file_with_options(
                &payload.recipient,
                &safe,
                caption,
                reply_to,
                payload.as_document,
                payload.view_once,
            )
        },
    )
    .await
}

async fn send_text_branch(
    state: &ApiState,
    tool_name: &str,
    payload: &SendPayload,
    text: &str,
) -> Result<SendResult, ApiError> {
    let mentions = payload.mentions.clone().unwrap_or_default();
    let reply_to = payload.reply_to_message_id.as_deref();
    run_outbound_send(
        state,
        tool_name,
        &payload.recipient,
        text,
        || verify_reply_quote_on_api(state, &payload.recipient, reply_to),
        || {
            state.gateway.send_text(
                &payload.recipient,
                text,
                reply_to,
                &mentions,
                payload.typing_seconds,
            )
        },
    )
    .await
}

pub(in crate::daemon::http_api) async fn handle_send_audio(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<SendAudioPayload>,
) -> Result<impl IntoResponse, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = payload.recipient.clone();
    let res: Result<SendResult, ApiError> = async {
        check_api_write(&state, &payload.recipient)?;
        check_api_chat_visible(&state, &payload.recipient)?;
        let reply_to = payload.reply_to_message_id.as_deref();
        verify_reply_quote_on_api(&state, &payload.recipient, reply_to)?;
        let canon = state
            .security
            .check_send_file_allowed(&payload.media_path)?;
        let safe = canon.to_string_lossy().to_string();
        let dedup_key = format!("{safe}|{}", payload.view_once);
        run_outbound_send(
            &state,
            "send_audio_message",
            &payload.recipient,
            &dedup_key,
            || verify_reply_quote_on_api(&state, &payload.recipient, reply_to),
            || {
                state.gateway.send_audio_with_options(
                    &payload.recipient,
                    &safe,
                    reply_to,
                    payload.view_once,
                )
            },
        )
        .await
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

pub(in crate::daemon::http_api) async fn handle_send_poll(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<SendPollPayload>,
) -> Result<impl IntoResponse, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = payload.recipient.clone();
    let res: Result<SendResult, ApiError> = async {
        check_api_write(&state, &payload.recipient)?;
        check_api_chat_visible(&state, &payload.recipient)?;
        let dedup_key = format!(
            "{}|{}|{}",
            payload.question,
            payload.options.join("\x1f"),
            payload.selectable_count
        );
        run_outbound_send(
            &state,
            "send_poll",
            &payload.recipient,
            &dedup_key,
            || Ok(()),
            || {
                state.gateway.send_poll(
                    &payload.recipient,
                    &payload.question,
                    &payload.options,
                    payload.selectable_count,
                )
            },
        )
        .await
    }
    .await;
    audit_http_mutation(&state, &headers, "send_poll", Some(&target), start, &res);
    Ok(Json(res?))
}

pub(in crate::daemon::http_api) async fn handle_forward(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<ForwardPayload>,
) -> Result<impl IntoResponse, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = payload.target_recipient.clone();
    let res: Result<SendResult, ApiError> = async {
        check_api_read(&state, &payload.source_chat_jid)?;
        check_api_chat_visible(&state, &payload.source_chat_jid)?;
        check_api_write(&state, &payload.target_recipient)?;
        check_api_chat_visible(&state, &payload.target_recipient)?;
        let dedup_key = format!("{}|{}", payload.source_chat_jid, payload.message_id);
        run_outbound_send(
            &state,
            "forward_message",
            &payload.target_recipient,
            &dedup_key,
            || {
                check_api_read(&state, &payload.source_chat_jid)?;
                check_api_chat_visible(&state, &payload.source_chat_jid)
            },
            || {
                state.gateway.forward_message(
                    &payload.source_chat_jid,
                    &payload.message_id,
                    &payload.target_recipient,
                )
            },
        )
        .await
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

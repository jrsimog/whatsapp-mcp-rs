use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};

use super::pairing_ui::{
    UiLang, no_store_headers, render_unlock_already_done_html, render_unlock_invalid_token_html,
    render_unlock_page_html,
};
use super::payloads::{RequestUnlockPayload, TokenQuery, VerifyUnlockPayload};
use super::{ApiError, ApiState, verify_bearer};
use crate::domain::chat_lock::{
    CHAT_LOCK_META_KEY, MAX_UNLOCK_TTL_SECS, MIN_UNLOCK_TTL_SECS, StoredSecretCode,
};
use crate::domain::models::LockedChatsStatus;
use crate::error::AppError;

fn load_optional_stored_secret_code(
    state: &ApiState,
) -> Result<Option<StoredSecretCode>, ApiError> {
    let Some(store) = state.store.as_ref() else {
        return Ok(None);
    };
    let Some(raw) = store.get_metadata(CHAT_LOCK_META_KEY)? else {
        return Ok(None);
    };
    let parsed = serde_json::from_str(&raw).map_err(|e| {
        ApiError::App(AppError::Protocol(format!(
            "corrupted chat lock metadata: {e}"
        )))
    })?;
    Ok(Some(parsed))
}

pub(super) async fn handle_locked_status(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<LockedChatsStatus>, ApiError> {
    verify_bearer(&state, &headers)?;
    Ok(Json(state.gateway.locked_chats_status().await?))
}

pub(super) async fn handle_locked_request_unlock(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<RequestUnlockPayload>,
) -> Result<Json<LockedChatsStatus>, ApiError> {
    verify_bearer(&state, &headers)?;
    Ok(Json(
        state
            .gateway
            .request_locked_chats_unlock(
                payload.ttl_seconds,
                payload.wait_seconds,
                payload.open_browser,
            )
            .await?,
    ))
}

pub(super) async fn handle_locked_verify(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<VerifyUnlockPayload>,
) -> Result<Json<LockedChatsStatus>, ApiError> {
    verify_bearer(&state, &headers)?;
    let stored = load_optional_stored_secret_code(&state)?;
    let ttl = state.chat_lock.verify_and_unlock_optional(
        &payload.code,
        stored.as_ref(),
        payload.ttl_seconds,
    )?;
    Ok(Json(LockedChatsStatus {
        unlocked: true,
        expires_in_seconds: Some(ttl),
        unlock_url: None,
        message: Some("Locked chats unlocked successfully.".to_string()),
    }))
}

pub(super) async fn handle_locked_lock(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<crate::domain::models::ActionResult>, ApiError> {
    verify_bearer(&state, &headers)?;
    Ok(Json(state.gateway.lock_chats_session().await?))
}

pub(super) async fn handle_unlock_page(
    State(state): State<ApiState>,
    req_headers: HeaderMap,
    Query(query): Query<TokenQuery>,
) -> Response {
    let headers = no_store_headers();
    let lang = UiLang::from_request(&req_headers, query.lang.as_deref());
    if state.chat_lock.is_unlocked() {
        return (
            StatusCode::OK,
            headers,
            Html(render_unlock_already_done_html(lang)),
        )
            .into_response();
    }
    if !state.chat_lock.validate_browser_token(&query.token) {
        return (
            StatusCode::FORBIDDEN,
            headers,
            Html(render_unlock_invalid_token_html(lang)),
        )
            .into_response();
    }
    let initial_ttl_secs = state.chat_lock.pending_ttl_secs();
    (
        headers,
        Html(render_unlock_page_html(lang, initial_ttl_secs)),
    )
        .into_response()
}

pub(super) async fn handle_unlock_submit(
    State(state): State<ApiState>,
    req_headers: HeaderMap,
    Query(query): Query<TokenQuery>,
    Json(payload): Json<VerifyUnlockPayload>,
) -> Response {
    let headers = no_store_headers();
    let lang = UiLang::from_request(&req_headers, query.lang.as_deref());
    if !state.chat_lock.validate_browser_token(&query.token) {
        return (
            StatusCode::FORBIDDEN,
            headers,
            Json(serde_json::json!({
                "ok": false,
                "error": "invalid unlock token"
            })),
        )
            .into_response();
    }
    if let Some(ttl) = payload.ttl_seconds
        && !(MIN_UNLOCK_TTL_SECS..=MAX_UNLOCK_TTL_SECS).contains(&ttl)
    {
        let err_msg = match lang {
            UiLang::Es => "La duración debe estar entre 3 minutos y 24 horas.",
            UiLang::En => "Duration must be between 3 minutes and 24 hours.",
        };
        return (
            StatusCode::BAD_REQUEST,
            headers,
            Json(serde_json::json!({
                "ok": false,
                "error": err_msg
            })),
        )
            .into_response();
    }
    let stored = match load_optional_stored_secret_code(&state) {
        Ok(s) => s,
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                headers,
                Json(serde_json::json!({ "ok": false, "error": err.message() })),
            )
                .into_response();
        }
    };
    match state.chat_lock.verify_and_unlock_optional(
        &payload.code,
        stored.as_ref(),
        payload.ttl_seconds,
    ) {
        Ok(ttl) => (
            StatusCode::OK,
            headers,
            Json(serde_json::json!({ "ok": true, "expires_in_seconds": ttl })),
        )
            .into_response(),
        Err(err) => {
            let msg = err.to_string();
            let mut headers = headers;
            if let Some(wait) = state.chat_lock.lockout_remaining_secs()
                && msg.contains("too many failed")
            {
                if let Ok(val) = HeaderValue::from_str(&wait.to_string()) {
                    headers.insert(header::RETRY_AFTER, val);
                }
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    headers,
                    Json(serde_json::json!({
                        "ok": false,
                        "error": msg,
                        "retry_after_seconds": wait,
                        "remaining_attempts": 0
                    })),
                )
                    .into_response();
            }
            let remaining = state.chat_lock.remaining_attempts();
            (
                StatusCode::FORBIDDEN,
                headers,
                Json(serde_json::json!({
                    "ok": false,
                    "error": msg,
                    "remaining_attempts": remaining
                })),
            )
                .into_response()
        }
    }
}

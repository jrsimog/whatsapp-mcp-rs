use std::time::Instant;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};

use super::pairing_ui::{
    UiLang, no_store_headers, render_unlock_already_done_html, render_unlock_invalid_token_html,
    render_unlock_page_html,
};
use super::payloads::{RequestUnlockPayload, TokenQuery, VerifyUnlockPayload};
use super::{ApiError, ApiState, audit_http_mutation, verify_bearer};
use crate::domain::chat_lock::{
    BrowserUnlockError, CHAT_LOCK_META_KEY, MAX_UNLOCK_TTL_SECS, MIN_UNLOCK_TTL_SECS,
    StoredSecretCode, UnlockOutcome,
};
use crate::domain::models::LockedChatsStatus;
use crate::error::AppError;
use crate::storage::sqlite::SqliteMessageStore;

fn load_optional_stored_secret_code(
    store: Option<&SqliteMessageStore>,
) -> Result<Option<StoredSecretCode>, ApiError> {
    let Some(store) = store else {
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
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let res: Result<LockedChatsStatus, ApiError> = async {
        if state.security.read_only {
            return Err(ApiError::App(AppError::Validation(
                "unlock_locked_chats is disabled in --read-only mode".to_string(),
            )));
        }
        Ok(state
            .gateway
            .request_locked_chats_unlock(
                payload.ttl_seconds,
                payload.wait_seconds,
                payload.open_browser,
            )
            .await?)
    }
    .await;
    audit_http_mutation(&state, &headers, "unlock_locked_chats", None, start, &res);
    Ok(Json(res?))
}

pub(super) async fn handle_locked_verify(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<VerifyUnlockPayload>,
) -> Result<Json<LockedChatsStatus>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    if state.security.read_only {
        let msg = "unlock_locked_chats is disabled in --read-only mode".to_string();
        let audit_res: Result<(), ApiError> = Err(ApiError::App(AppError::Validation(msg.clone())));
        audit_http_mutation(
            &state,
            &headers,
            "unlock_locked_chats",
            None,
            start,
            &audit_res,
        );
        return Err(ApiError::App(AppError::Validation(msg)));
    }
    let store = state.store.clone();
    let chat_lock = state.chat_lock.clone();
    let code = payload.code;
    let ttl_req = payload.ttl_seconds;
    let res: Result<LockedChatsStatus, ApiError> = async {
        let ttl = tokio::task::spawn_blocking(move || {
            let stored = load_optional_stored_secret_code(store.as_ref())?;
            chat_lock
                .verify_and_unlock_optional(&code, stored.as_ref(), ttl_req)
                .map_err(ApiError::from)
        })
        .await
        .map_err(|e| ApiError::App(AppError::Protocol(format!("unlock worker failed: {e}"))))??;
        Ok(LockedChatsStatus {
            unlocked: true,
            expires_in_seconds: Some(ttl),
            unlock_url: None,
            message: Some("Locked chats unlocked successfully.".to_string()),
        })
    }
    .await;
    audit_http_mutation(&state, &headers, "unlock_locked_chats", None, start, &res);
    Ok(Json(res?))
}

pub(super) async fn handle_locked_lock(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<crate::domain::models::ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let res: Result<crate::domain::models::ActionResult, ApiError> = async {
        if state.security.read_only {
            return Err(ApiError::App(AppError::Validation(
                "lock_locked_chats is disabled in --read-only mode".to_string(),
            )));
        }
        Ok(state.gateway.lock_chats_session().await?)
    }
    .await;
    audit_http_mutation(&state, &headers, "lock_locked_chats", None, start, &res);
    Ok(Json(res?))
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
    let start = Instant::now();
    let headers = no_store_headers();
    if state.security.read_only {
        let msg = "unlock_locked_chats is disabled in --read-only mode";
        let audit_res: Result<(), ApiError> = Err(ApiError::Forbidden(msg.to_string()));
        audit_http_mutation(
            &state,
            &req_headers,
            "unlock_locked_chats",
            None,
            start,
            &audit_res,
        );
        return (
            StatusCode::FORBIDDEN,
            headers,
            Json(serde_json::json!({ "ok": false, "error": msg })),
        )
            .into_response();
    }
    let lang = UiLang::from_request(&req_headers, query.lang.as_deref());
    if !state.chat_lock.validate_browser_token(&query.token) {
        let audit_res: Result<(), ApiError> =
            Err(ApiError::Forbidden("invalid unlock token".to_string()));
        audit_http_mutation(
            &state,
            &req_headers,
            "unlock_locked_chats",
            None,
            start,
            &audit_res,
        );
        return invalid_token_response(headers);
    }
    if let Some(ttl) = payload.ttl_seconds
        && !(MIN_UNLOCK_TTL_SECS..=MAX_UNLOCK_TTL_SECS).contains(&ttl)
    {
        let err_msg = match lang {
            UiLang::Es => "La duración debe estar entre 3 minutos y 24 horas.",
            UiLang::En => "Duration must be between 3 minutes and 24 hours.",
        };
        let audit_res: Result<(), ApiError> =
            Err(ApiError::App(AppError::Validation(err_msg.to_string())));
        audit_http_mutation(
            &state,
            &req_headers,
            "unlock_locked_chats",
            None,
            start,
            &audit_res,
        );
        return (
            StatusCode::BAD_REQUEST,
            headers,
            Json(serde_json::json!({ "ok": false, "error": err_msg })),
        )
            .into_response();
    }
    let (resp, audit_res) =
        run_browser_unlock_verify(&state, query.token, payload, headers, lang).await;
    audit_http_mutation(
        &state,
        &req_headers,
        "unlock_locked_chats",
        None,
        start,
        &audit_res,
    );
    resp
}

async fn run_browser_unlock_verify(
    state: &ApiState,
    token: String,
    payload: VerifyUnlockPayload,
    headers: HeaderMap,
    lang: UiLang,
) -> (Response, Result<(), ApiError>) {
    let store = state.store.clone();
    let chat_lock = state.chat_lock.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        let stored = load_optional_stored_secret_code(store.as_ref())?;
        Ok::<Result<UnlockOutcome, BrowserUnlockError>, ApiError>(
            chat_lock.verify_browser_unlock_optional(
                &token,
                &payload.code,
                stored.as_ref(),
                payload.ttl_seconds,
            ),
        )
    })
    .await;

    match outcome {
        Ok(Ok(result)) => map_browser_unlock_result(result, headers, lang),
        Ok(Err(err)) => {
            let msg = err.message();
            let resp = (
                StatusCode::INTERNAL_SERVER_ERROR,
                headers,
                Json(serde_json::json!({ "ok": false, "error": msg })),
            )
                .into_response();
            (resp, Err(err))
        }
        Err(join_err) => {
            let err = ApiError::App(AppError::Protocol(format!(
                "unlock worker failed: {join_err}"
            )));
            let resp = (
                StatusCode::INTERNAL_SERVER_ERROR,
                headers,
                Json(serde_json::json!({ "ok": false, "error": err.message() })),
            )
                .into_response();
            (resp, Err(err))
        }
    }
}

fn map_browser_unlock_result(
    result: Result<UnlockOutcome, BrowserUnlockError>,
    mut headers: HeaderMap,
    lang: UiLang,
) -> (Response, Result<(), ApiError>) {
    match result {
        Ok(outcome) => (
            (
                StatusCode::OK,
                headers,
                Json(serde_json::json!({
                    "ok": true,
                    "expires_in_seconds": outcome.expires_in_seconds
                })),
            )
                .into_response(),
            Ok(()),
        ),
        Err(BrowserUnlockError::InvalidToken) => (
            invalid_token_response(headers),
            Err(ApiError::Forbidden("invalid unlock token".to_string())),
        ),
        Err(BrowserUnlockError::LockedOut {
            retry_after_seconds,
        }) => {
            let msg = match lang {
                UiLang::Es => format!(
                    "demasiados intentos fallidos; vuelve a intentarlo en {retry_after_seconds}s"
                ),
                UiLang::En => {
                    format!("too many failed unlock attempts; try again in {retry_after_seconds}s")
                }
            };
            if let Ok(val) = HeaderValue::from_str(&retry_after_seconds.to_string()) {
                headers.insert(header::RETRY_AFTER, val);
            }
            let resp = (
                StatusCode::TOO_MANY_REQUESTS,
                headers,
                Json(serde_json::json!({
                    "ok": false,
                    "error": msg,
                    "retry_after_seconds": retry_after_seconds,
                    "remaining_attempts": 0
                })),
            )
                .into_response();
            (resp, Err(ApiError::Forbidden(msg)))
        }
        Err(BrowserUnlockError::InvalidSecretCode { remaining_attempts }) => {
            let msg = match lang {
                UiLang::Es => "código secreto inválido",
                UiLang::En => "invalid secret code",
            };
            let resp = (
                StatusCode::FORBIDDEN,
                headers,
                Json(serde_json::json!({
                    "ok": false,
                    "error": msg,
                    "remaining_attempts": remaining_attempts
                })),
            )
                .into_response();
            (resp, Err(ApiError::Forbidden(msg.to_string())))
        }
    }
}

fn invalid_token_response(headers: HeaderMap) -> Response {
    (
        StatusCode::FORBIDDEN,
        headers,
        Json(serde_json::json!({
            "ok": false,
            "error": "invalid unlock token"
        })),
    )
        .into_response()
}

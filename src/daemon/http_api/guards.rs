//! Authorization, chat-lock visibility, reply-quote isolation, audit, and outbound send guards.

use std::future::Future;
use std::time::Instant;

use axum::http::{HeaderMap, header};

use super::{ApiError, ApiState};
use crate::domain::security::{
    BearerScope, INTERNAL_AUDITED_HEADER, authenticate_bearer_scope, validate_reply_quote_isolation,
};
use crate::error::{AppError, AppResult};

pub(in crate::daemon) fn verify_bearer(
    state: &ApiState,
    headers: &HeaderMap,
) -> Result<BearerScope, ApiError> {
    let supplied = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| raw.strip_prefix("Bearer "))
        .map(str::trim);

    authenticate_bearer_scope(
        state.api_token.as_deref(),
        state.security.read_only_api_token.as_deref(),
        supplied,
    )
    .ok_or(ApiError::Unauthorized)
}

pub(in crate::daemon) fn verify_reply_quote_on_api(
    state: &ApiState,
    target: &str,
    reply_to_message_id: Option<&str>,
) -> Result<(), ApiError> {
    let Some(quoted_id) = reply_to_message_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let Some(ref store) = state.store else {
        return Ok(());
    };
    let (quoted_chats, _any_locked) = store.find_quoted_message_chats(quoted_id)?;
    let unlocked = state.chat_lock.is_unlocked();
    let visible_chats: Vec<String> = quoted_chats
        .into_iter()
        .filter(|chat| {
            if !unlocked && store.is_chat_locked(chat).unwrap_or(true) {
                return false;
            }
            if state.security.allowed_chats.is_some() {
                let candidates = store.resolve_jid_equivalents(chat);
                return state.security.is_any_chat_allowed(&candidates);
            }
            true
        })
        .collect();
    let target_candidates = store.resolve_jid_equivalents(target);
    validate_reply_quote_isolation(quoted_id, &visible_chats, &target_candidates)?;
    Ok(())
}

pub(in crate::daemon) fn resolve_candidates(state: &ApiState, raw_jid: &str) -> Vec<String> {
    match state.store {
        Some(ref store) => store.resolve_jid_equivalents(raw_jid),
        None => vec![raw_jid.trim().to_string()],
    }
}

pub(in crate::daemon) fn check_api_read(state: &ApiState, chat_jid: &str) -> Result<(), ApiError> {
    let candidates = resolve_candidates(state, chat_jid);
    state
        .security
        .check_chat_read_candidates(chat_jid, &candidates)
        .map_err(ApiError::from)
}

pub(in crate::daemon) fn check_api_write(state: &ApiState, target: &str) -> Result<(), ApiError> {
    let candidates = resolve_candidates(state, target);
    state
        .security
        .check_write_candidates(Some(target), &candidates)
        .map_err(ApiError::from)
}

fn is_chat_locked_fail_closed(state: &ApiState, chat_jid: &str) -> bool {
    if state.chat_lock.is_unlocked() {
        return false;
    }
    state
        .store
        .as_ref()
        .is_some_and(|s| s.is_chat_locked(chat_jid).unwrap_or(true))
}

pub(in crate::daemon) fn is_chat_visible_and_allowed(state: &ApiState, chat_jid: &str) -> bool {
    if is_chat_locked_fail_closed(state, chat_jid) {
        return false;
    }
    if state.security.allowed_chats.is_some() {
        let candidates = resolve_candidates(state, chat_jid);
        if !state.security.is_any_chat_allowed(&candidates) {
            return false;
        }
    }
    true
}

pub(in crate::daemon) fn check_api_chat_visible(
    state: &ApiState,
    chat_jid: &str,
) -> Result<(), ApiError> {
    if is_chat_locked_fail_closed(state, chat_jid) {
        return Err(ApiError::App(AppError::NotFound(format!(
            "chat '{chat_jid}' not found"
        ))));
    }
    Ok(())
}

pub(in crate::daemon) fn audit_http_mutation<T>(
    state: &ApiState,
    headers: &HeaderMap,
    tool: &str,
    target: Option<&str>,
    start: Instant,
    res: &Result<T, ApiError>,
) {
    if headers.contains_key(INTERNAL_AUDITED_HEADER) {
        return;
    }
    let Some(ref audit) = state.audit else {
        return;
    };
    let latency_ms = start.elapsed().as_secs_f64() * 1000.0;
    let (outcome, detail) = match res {
        Ok(_) => ("ok", None),
        Err(ApiError::Unauthorized) => {
            ("error", Some("missing or invalid bearer token".to_string()))
        }
        Err(ApiError::Forbidden(msg)) => ("error", Some(msg.clone())),
        Err(ApiError::App(err)) => ("error", Some(err.to_string())),
    };
    if let Err(err) = audit.log(
        "http-api",
        tool,
        target,
        outcome,
        latency_ms,
        detail.as_deref(),
    ) {
        tracing::warn!(tool, "failed to write HTTP audit log entry: {err}");
    }
}

pub(in crate::daemon) async fn run_outbound_send<T, F, Fut>(
    state: &ApiState,
    tool_name: &str,
    target: &str,
    dedup_key: &str,
    extra_post_jitter_check: impl FnOnce() -> Result<(), ApiError>,
    action: F,
) -> Result<T, ApiError>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = AppResult<T>>,
{
    let in_flight = state
        .security
        .begin_outbound_mutation(tool_name, target, dedup_key)?;
    let permit = state.security.reserve_outbound_send()?;
    if let Some(jitter) = state.security.compute_send_jitter() {
        tokio::time::sleep(jitter).await;
        if state.security.is_kill_switch_enabled() {
            return Err(AppError::Validation(
                "outbound_kill_switch_active: all outbound WhatsApp writes are currently paused"
                    .to_string(),
            )
            .into());
        }
        check_api_write(state, target)?;
        check_api_chat_visible(state, target)?;
        extra_post_jitter_check()?;
    }
    match action().await {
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

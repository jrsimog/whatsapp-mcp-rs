//! Daemon HTTP handlers for `v0.5.0` safety controls, stickers, VoIP, and Business labels.

mod groups_communities;

use std::time::Instant;

use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use serde::Deserialize;

use super::check_write_global;
use crate::daemon::http_api::{
    ApiError, ApiState, audit_http_mutation, check_api_chat_visible, check_api_read,
    check_api_write, is_chat_visible_and_allowed, run_outbound_send, verify_bearer,
    verify_reply_quote_on_api,
};
use crate::domain::models::{
    ActionResult, CallLinkInfo, ChatLabelsSnapshot, OutboundSafetyStatus, PresenceInfo, SendResult,
};
use crate::domain::presence::{
    PresenceWaitSecs, STEALTH_PRESENCE_NOTE, pace_locked_presence_response, validate_presence_jid,
};
use crate::error::AppError;

pub(super) use groups_communities::{
    handle_group_requests_action, handle_group_settings, handle_join_group,
    handle_list_communities, handle_manage_community, handle_newsletter_messages,
};

#[derive(Deserialize)]
pub(super) struct KillSwitchPayload {
    enabled: bool,
}

#[derive(Deserialize)]
pub(super) struct SendStickerPayload {
    recipient: String,
    media_path: String,
    #[serde(default)]
    audio_path: Option<String>,
    #[serde(default)]
    reply_to_message_id: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct RejectCallPayload {
    call_id: String,
    caller_jid: String,
}

#[derive(Deserialize)]
pub(super) struct CallLinkPayload {
    #[serde(default = "default_voice_media")]
    media: String,
}

fn default_voice_media() -> String {
    "voice".to_string()
}

#[derive(Deserialize)]
pub(super) struct ManageLabelPayload {
    action: String,
    #[serde(default)]
    label_id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    color: Option<i32>,
}

#[derive(Deserialize)]
pub(super) struct SetChatLabelsPayload {
    chat_jid: String,
    action: String,
    label_ids: Vec<String>,
}

#[derive(Deserialize)]
pub(super) struct PresencePayload {
    jid: String,
    #[serde(default)]
    wait_seconds: Option<u32>,
}

pub(super) async fn handle_presence(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<PresencePayload>,
) -> Result<Json<PresenceInfo>, ApiError> {
    verify_bearer(&state, &headers)?;
    let wait_secs = PresenceWaitSecs::try_from(p.wait_seconds.unwrap_or(3))?;
    let normalized = validate_presence_jid(&p.jid)?;
    check_api_read(&state, &normalized)?;

    if !state.chat_lock.is_unlocked()
        && let Some(ref store) = state.store
    {
        let candidates = store.resolve_jid_equivalents(&normalized);
        if candidates
            .iter()
            .any(|c| !matches!(store.is_chat_locked(c), Ok(false)))
        {
            let health = state.gateway.health().await?;
            pace_locked_presence_response(
                &state.presence_cooldown,
                &candidates,
                &normalized,
                health.protocol.status,
                wait_secs,
            )
            .await;
            let note = if health.protocol.stealth_presence == Some(true) {
                STEALTH_PRESENCE_NOTE
            } else {
                ""
            };
            return Ok(Json(PresenceInfo::unknown(normalized, note)));
        }
    }

    let out = state.gateway.check_presence(&normalized, wait_secs).await?;
    if !state.chat_lock.is_unlocked()
        && let Some(ref store) = state.store
        && store
            .resolve_jid_equivalents(&normalized)
            .iter()
            .any(|c| !matches!(store.is_chat_locked(c), Ok(false)))
    {
        let health = state.gateway.health().await?;
        let note = if health.protocol.stealth_presence == Some(true) {
            STEALTH_PRESENCE_NOTE
        } else {
            ""
        };
        return Ok(Json(PresenceInfo::unknown(normalized, note)));
    }

    Ok(Json(out))
}

pub(super) async fn handle_kill_switch(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<KillSwitchPayload>,
) -> Result<Json<OutboundSafetyStatus>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    if state.security.read_only {
        return Err(ApiError::App(AppError::Validation(
            "set_outbound_kill_switch is disabled in --read-only mode".to_string(),
        )));
    }
    let status = state.security.set_kill_switch(p.enabled);
    let res: Result<OutboundSafetyStatus, ApiError> = Ok(status);
    audit_http_mutation(
        &state,
        &headers,
        "set_outbound_kill_switch",
        None,
        start,
        &res,
    );
    Ok(Json(res?))
}

pub(super) async fn handle_send_sticker(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<SendStickerPayload>,
) -> Result<Json<SendResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.recipient.clone();
    let res: Result<SendResult, ApiError> = async {
        check_api_write(&state, &p.recipient)?;
        check_api_chat_visible(&state, &p.recipient)?;
        let reply_to = p.reply_to_message_id.as_deref();
        verify_reply_quote_on_api(&state, &p.recipient, reply_to)?;
        let canon = state.security.check_send_file_allowed(&p.media_path)?;
        let safe = canon.to_string_lossy().to_string();
        let safe_audio = match p
            .audio_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw_aud) => Some(
                state
                    .security
                    .check_send_file_allowed(raw_aud)?
                    .to_string_lossy()
                    .to_string(),
            ),
            None => None,
        };
        let dedup_key = match safe_audio.as_deref() {
            Some(aud) => format!("{safe}|{aud}"),
            None => safe.clone(),
        };
        run_outbound_send(
            &state,
            "send_sticker",
            &p.recipient,
            &dedup_key,
            || verify_reply_quote_on_api(&state, &p.recipient, reply_to),
            || {
                state
                    .gateway
                    .send_sticker(&p.recipient, &safe, safe_audio.as_deref(), reply_to)
            },
        )
        .await
    }
    .await;
    audit_http_mutation(&state, &headers, "send_sticker", Some(&target), start, &res);
    Ok(Json(res?))
}

pub(super) async fn handle_reject_call(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<RejectCallPayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.caller_jid.clone();
    let res: Result<ActionResult, ApiError> = async {
        check_api_write(&state, &p.caller_jid)?;
        check_api_chat_visible(&state, &p.caller_jid)?;
        Ok(state.gateway.reject_call(&p.call_id, &p.caller_jid).await?)
    }
    .await;
    audit_http_mutation(&state, &headers, "reject_call", Some(&target), start, &res);
    Ok(Json(res?))
}

pub(super) async fn handle_create_call_link(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<CallLinkPayload>,
) -> Result<Json<CallLinkInfo>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let res: Result<CallLinkInfo, ApiError> = async {
        check_write_global(&state)?;
        Ok(state.gateway.create_call_link(&p.media).await?)
    }
    .await;
    audit_http_mutation(&state, &headers, "create_call_link", None, start, &res);
    Ok(Json(res?))
}

pub(super) async fn handle_list_labels(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<ChatLabelsSnapshot>, ApiError> {
    verify_bearer(&state, &headers)?;
    let mut snap = state.gateway.list_labels().await?;
    for label in &mut snap.labels {
        label
            .chat_jids
            .retain(|jid| is_chat_visible_and_allowed(&state, jid));
        label.chat_count = label.chat_jids.len();
    }
    Ok(Json(snap))
}

pub(super) async fn handle_manage_label(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<ManageLabelPayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let res: Result<ActionResult, ApiError> = async {
        check_write_global(&state)?;
        Ok(state
            .gateway
            .manage_label(&p.action, p.label_id.as_deref(), p.name.as_deref(), p.color)
            .await?)
    }
    .await;
    audit_http_mutation(&state, &headers, "manage_label", None, start, &res);
    Ok(Json(res?))
}

pub(super) async fn handle_set_chat_labels(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<SetChatLabelsPayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.chat_jid.clone();
    let res: Result<ActionResult, ApiError> = async {
        check_api_write(&state, &p.chat_jid)?;
        check_api_chat_visible(&state, &p.chat_jid)?;
        Ok(state
            .gateway
            .set_chat_labels(&p.chat_jid, &p.action, &p.label_ids)
            .await?)
    }
    .await;
    audit_http_mutation(
        &state,
        &headers,
        "set_chat_labels",
        Some(&target),
        start,
        &res,
    );
    Ok(Json(res?))
}

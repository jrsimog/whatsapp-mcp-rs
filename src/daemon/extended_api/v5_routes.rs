//! Daemon HTTP handlers for `v0.5.0` safety controls, stickers, VoIP, Business labels,
//! Communities, Group governance, and Channel messages.

use std::time::Instant;

use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use serde::Deserialize;

use super::check_write_global;
use crate::daemon::http_api::{
    ApiError, ApiState, audit_http_mutation, check_api_chat_visible, check_api_read,
    check_api_write, resolve_candidates, verify_bearer, verify_reply_quote_on_api,
};
use crate::domain::models::{
    ActionResult, CallLinkInfo, ChatLabelsSnapshot, CommunitySummary, GroupInviteOutcome,
    NewsletterMessageSummary, OutboundSafetyStatus, SendResult,
};
use crate::domain::security::BearerScope;
use crate::error::AppError;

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
pub(super) struct GroupSettingsPayload {
    group_jid: String,
    #[serde(default)]
    announce_only: Option<bool>,
    #[serde(default)]
    locked_info: Option<bool>,
    #[serde(default)]
    ephemeral_seconds: Option<u32>,
    #[serde(default)]
    membership_approval: Option<bool>,
}

#[derive(Deserialize)]
pub(super) struct GroupRequestsActionPayload {
    group_jid: String,
    action: String,
    participants: Vec<String>,
}

#[derive(Deserialize)]
pub(super) struct JoinGroupPayload {
    invite: String,
    #[serde(default)]
    preview_only: bool,
}

#[derive(Deserialize)]
pub(super) struct ManageCommunityPayload {
    action: String,
    #[serde(default)]
    community_jid: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    subgroup_jids: Vec<String>,
    #[serde(default)]
    participants: Vec<String>,
    #[serde(default)]
    remove_orphan_members: bool,
}

#[derive(Deserialize)]
pub(super) struct NewsletterMessagesPayload {
    newsletter_jid: String,
    #[serde(default = "default_newsletter_count")]
    count: u32,
    #[serde(default)]
    before_server_id: Option<u64>,
}

fn default_newsletter_count() -> u32 {
    20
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
        verify_reply_quote_on_api(&state, &p.recipient, p.reply_to_message_id.as_deref())?;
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
        let in_flight =
            state
                .security
                .begin_outbound_mutation("send_sticker", &p.recipient, &dedup_key)?;
        let permit = state.security.reserve_outbound_send()?;
        if let Some(jitter) = state.security.compute_send_jitter() {
            tokio::time::sleep(jitter).await;
        }
        match state
            .gateway
            .send_sticker(
                &p.recipient,
                &safe,
                safe_audio.as_deref(),
                p.reply_to_message_id.as_deref(),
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
        check_write_global(&state)?;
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
    let filter_locked = !state.chat_lock.is_unlocked();
    let filter_allowlist = state.security.allowed_chats.is_some();
    if filter_locked || filter_allowlist {
        for label in &mut snap.labels {
            label.chat_jids.retain(|jid| {
                let locked_ok = !filter_locked
                    || !state
                        .store
                        .as_ref()
                        .and_then(|s| s.is_chat_locked(jid).ok())
                        .unwrap_or(false);
                let allowed_ok = !filter_allowlist || {
                    let candidates = resolve_candidates(&state, jid);
                    state.security.is_any_chat_allowed(&candidates)
                };
                locked_ok && allowed_ok
            });
            label.chat_count = label.chat_jids.len();
        }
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

pub(super) async fn handle_group_settings(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<GroupSettingsPayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.group_jid.clone();
    let res: Result<ActionResult, ApiError> = async {
        check_api_write(&state, &p.group_jid)?;
        check_api_chat_visible(&state, &p.group_jid)?;
        Ok(state
            .gateway
            .update_group_settings(
                &p.group_jid,
                p.announce_only,
                p.locked_info,
                p.ephemeral_seconds,
                p.membership_approval,
            )
            .await?)
    }
    .await;
    audit_http_mutation(
        &state,
        &headers,
        "update_group_settings",
        Some(&target),
        start,
        &res,
    );
    Ok(Json(res?))
}

pub(super) async fn handle_group_requests_action(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<GroupRequestsActionPayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.group_jid.clone();
    let res: Result<ActionResult, ApiError> = async {
        check_api_write(&state, &p.group_jid)?;
        check_api_chat_visible(&state, &p.group_jid)?;
        Ok(state
            .gateway
            .handle_group_membership_requests(&p.group_jid, &p.action, &p.participants)
            .await?)
    }
    .await;
    audit_http_mutation(
        &state,
        &headers,
        "handle_group_membership_requests",
        Some(&target),
        start,
        &res,
    );
    Ok(Json(res?))
}

pub(super) async fn handle_join_group(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<JoinGroupPayload>,
) -> Result<Json<GroupInviteOutcome>, ApiError> {
    let start = Instant::now();
    let scope = verify_bearer(&state, &headers)?;
    if !p.preview_only && scope == BearerScope::ReadOnly {
        return Err(ApiError::Forbidden(
            "operation rejected: bearer token has read-only scope".to_string(),
        ));
    }
    let res: Result<GroupInviteOutcome, ApiError> = async {
        if !p.preview_only {
            check_write_global(&state)?;
        }
        Ok(state
            .gateway
            .join_group_by_invite(&p.invite, p.preview_only)
            .await?)
    }
    .await;
    if !p.preview_only {
        audit_http_mutation(&state, &headers, "join_group_by_invite", None, start, &res);
    }
    Ok(Json(res?))
}

pub(super) async fn handle_list_communities(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<CommunitySummary>>, ApiError> {
    verify_bearer(&state, &headers)?;
    let mut list = state.gateway.list_communities().await?;
    if state.security.allowed_chats.is_some() {
        list.retain(|c| {
            let candidates = resolve_candidates(&state, &c.jid);
            state.security.is_any_chat_allowed(&candidates)
        });
    }
    if !state.chat_lock.is_unlocked()
        && let Some(ref store) = state.store
    {
        list.retain(|c| !store.is_chat_locked(&c.jid).unwrap_or(false));
    }
    Ok(Json(list))
}

pub(super) async fn handle_manage_community(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<ManageCommunityPayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.community_jid.clone();
    let res: Result<ActionResult, ApiError> = async {
        if let Some(ref cid) = p.community_jid {
            check_api_write(&state, cid)?;
            check_api_chat_visible(&state, cid)?;
        } else {
            check_write_global(&state)?;
        }
        Ok(state
            .gateway
            .manage_community(
                &p.action,
                p.community_jid.as_deref(),
                p.name.as_deref(),
                p.description.as_deref(),
                &p.subgroup_jids,
                &p.participants,
                p.remove_orphan_members,
            )
            .await?)
    }
    .await;
    audit_http_mutation(
        &state,
        &headers,
        "manage_community",
        target.as_deref(),
        start,
        &res,
    );
    Ok(Json(res?))
}

pub(super) async fn handle_newsletter_messages(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<NewsletterMessagesPayload>,
) -> Result<Json<Vec<NewsletterMessageSummary>>, ApiError> {
    verify_bearer(&state, &headers)?;
    check_api_read(&state, &p.newsletter_jid)?;
    check_api_chat_visible(&state, &p.newsletter_jid)?;
    Ok(Json(
        state
            .gateway
            .get_newsletter_messages(&p.newsletter_jid, p.count, p.before_server_id)
            .await?,
    ))
}

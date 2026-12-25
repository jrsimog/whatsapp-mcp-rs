//! Daemon HTTP handlers for group governance, communities, and newsletter messages.

use std::time::Instant;

use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use serde::Deserialize;

use crate::daemon::extended_api::check_write_global;
use crate::daemon::http_api::{
    ApiError, ApiState, audit_http_mutation, check_api_chat_visible, check_api_read,
    check_api_write, is_chat_visible_and_allowed, verify_bearer,
};
use crate::domain::models::{
    ActionResult, CommunitySummary, GroupInviteOutcome, NewsletterMessageSummary,
};
use crate::domain::security::BearerScope;

#[derive(Deserialize)]
pub(in crate::daemon::extended_api) struct GroupSettingsPayload {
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
pub(in crate::daemon::extended_api) struct GroupRequestsActionPayload {
    group_jid: String,
    action: String,
    participants: Vec<String>,
}

#[derive(Deserialize)]
pub(in crate::daemon::extended_api) struct JoinGroupPayload {
    invite: String,
    #[serde(default)]
    preview_only: bool,
}

#[derive(Deserialize)]
pub(in crate::daemon::extended_api) struct ManageCommunityPayload {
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
pub(in crate::daemon::extended_api) struct NewsletterMessagesPayload {
    newsletter_jid: String,
    #[serde(default = "default_newsletter_count")]
    count: u32,
    #[serde(default)]
    before_server_id: Option<u64>,
}

fn default_newsletter_count() -> u32 {
    20
}

pub(in crate::daemon::extended_api) async fn handle_group_settings(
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

pub(in crate::daemon::extended_api) async fn handle_group_requests_action(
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

pub(in crate::daemon::extended_api) async fn handle_join_group(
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
        let preview = state.gateway.join_group_by_invite(&p.invite, true).await?;
        check_api_chat_visible(&state, &preview.jid)?;
        check_api_read(&state, &preview.jid)?;
        if p.preview_only {
            return Ok(preview);
        }
        check_api_write(&state, &preview.jid)?;
        Ok(state.gateway.join_group_by_invite(&p.invite, false).await?)
    }
    .await;
    if !p.preview_only {
        audit_http_mutation(&state, &headers, "join_group_by_invite", None, start, &res);
    }
    Ok(Json(res?))
}

pub(in crate::daemon::extended_api) async fn handle_list_communities(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<CommunitySummary>>, ApiError> {
    verify_bearer(&state, &headers)?;
    let mut list = state.gateway.list_communities().await?;
    list.retain_mut(|community| {
        if !is_chat_visible_and_allowed(&state, &community.jid) {
            return false;
        }
        community
            .subgroups
            .retain(|sub| is_chat_visible_and_allowed(&state, &sub.jid));
        true
    });
    Ok(Json(list))
}

pub(in crate::daemon::extended_api) async fn handle_manage_community(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<ManageCommunityPayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.community_jid.clone();
    let res: Result<ActionResult, ApiError> = async {
        match p.community_jid {
            Some(ref cid) => {
                check_api_write(&state, cid)?;
                check_api_chat_visible(&state, cid)?;
            }
            None => check_write_global(&state)?,
        }
        for sub_jid in &p.subgroup_jids {
            check_api_write(&state, sub_jid)?;
            check_api_chat_visible(&state, sub_jid)?;
        }
        for part in &p.participants {
            check_api_write(&state, part)?;
            check_api_chat_visible(&state, part)?;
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

pub(in crate::daemon::extended_api) async fn handle_newsletter_messages(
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

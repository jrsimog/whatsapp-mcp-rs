use std::time::Instant;

use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use serde::Deserialize;

use crate::domain::models::{
    ActionResult, BlockedContactInfo, BusinessPayload, NewsletterSummary, NumberCheckResult,
    ProfilePictureInfo,
};

use super::check_write_global;
use crate::daemon::http_api::{
    ApiError, ApiState, audit_http_mutation, check_api_chat_visible, check_api_read,
    check_api_write, is_chat_visible_and_allowed, verify_bearer,
};

#[derive(Deserialize)]
pub(super) struct SaveContactPayload {
    jid: String,
    #[serde(default)]
    full_name: Option<String>,
    #[serde(default)]
    first_name: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct JidPayload {
    jid: String,
}

#[derive(Deserialize)]
pub(super) struct BlockPayload {
    jid: String,
    blocked: bool,
}

#[derive(Deserialize)]
pub(super) struct ProfilePicturePayload {
    jid: String,
    #[serde(default)]
    full_resolution: bool,
}

#[derive(Deserialize)]
pub(super) struct UpdateProfilePayload {
    #[serde(default)]
    push_name: Option<String>,
    #[serde(default)]
    status_text: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct ManageNewsletterPayload {
    newsletter_jid: String,
    action: String,
}

#[derive(Deserialize)]
pub(super) struct BusinessListPayload {
    jid: String,
    #[serde(default = "default_biz_limit")]
    limit: u32,
    #[serde(default)]
    after: Option<String>,
}

fn default_biz_limit() -> u32 {
    20
}

#[derive(Deserialize)]
pub(super) struct BusinessOrderPayload {
    jid: String,
    order_id: String,
    token: String,
}

pub(super) async fn handle_save_contact(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<SaveContactPayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.jid.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &p.jid)?;
        check_api_chat_visible(&state, &p.jid)?;
        Ok(state
            .gateway
            .save_contact(&p.jid, p.full_name.as_deref(), p.first_name.as_deref())
            .await?)
    }
    .await;
    audit_http_mutation(&state, &headers, "save_contact", Some(&target), start, &res);
    Ok(Json(res?))
}

pub(super) async fn handle_remove_contact(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<JidPayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.jid.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &p.jid)?;
        check_api_chat_visible(&state, &p.jid)?;
        Ok(state.gateway.remove_contact(&p.jid).await?)
    }
    .await;
    audit_http_mutation(
        &state,
        &headers,
        "remove_contact",
        Some(&target),
        start,
        &res,
    );
    Ok(Json(res?))
}

pub(super) async fn handle_list_blocked(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<BlockedContactInfo>>, ApiError> {
    verify_bearer(&state, &headers)?;
    let mut blocked = state.gateway.list_blocked_contacts().await?;
    blocked.retain(|entry| is_chat_visible_and_allowed(&state, &entry.jid));
    Ok(Json(blocked))
}

pub(super) async fn handle_block_contact(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<BlockPayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.jid.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &p.jid)?;
        check_api_chat_visible(&state, &p.jid)?;
        Ok(state.gateway.set_contact_blocked(&p.jid, p.blocked).await?)
    }
    .await;
    audit_http_mutation(
        &state,
        &headers,
        "set_contact_blocked",
        Some(&target),
        start,
        &res,
    );
    Ok(Json(res?))
}

pub(super) async fn handle_profile_picture(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<ProfilePicturePayload>,
) -> Result<Json<ProfilePictureInfo>, ApiError> {
    verify_bearer(&state, &headers)?;
    check_api_read(&state, &p.jid)?;
    check_api_chat_visible(&state, &p.jid)?;
    Ok(Json(
        state
            .gateway
            .get_profile_picture(&p.jid, p.full_resolution)
            .await?,
    ))
}

pub(super) async fn handle_update_profile(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<UpdateProfilePayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let res: Result<_, ApiError> = async {
        check_write_global(&state)?;
        Ok(state
            .gateway
            .update_profile(p.push_name.as_deref(), p.status_text.as_deref())
            .await?)
    }
    .await;
    audit_http_mutation(&state, &headers, "update_profile", None, start, &res);
    Ok(Json(res?))
}

pub(super) async fn handle_list_newsletters(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<NewsletterSummary>>, ApiError> {
    verify_bearer(&state, &headers)?;
    let mut out = state.gateway.list_newsletters().await?;
    out.retain(|n| is_chat_visible_and_allowed(&state, &n.jid));
    Ok(Json(out))
}

pub(super) async fn handle_manage_newsletter(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<ManageNewsletterPayload>,
) -> Result<Json<ActionResult>, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = p.newsletter_jid.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &p.newsletter_jid)?;
        check_api_chat_visible(&state, &p.newsletter_jid)?;
        Ok(state
            .gateway
            .manage_newsletter(&p.newsletter_jid, &p.action)
            .await?)
    }
    .await;
    audit_http_mutation(
        &state,
        &headers,
        "manage_newsletter",
        Some(&target),
        start,
        &res,
    );
    Ok(Json(res?))
}

pub(super) async fn handle_business_catalog(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<BusinessListPayload>,
) -> Result<Json<BusinessPayload>, ApiError> {
    verify_bearer(&state, &headers)?;
    check_api_read(&state, &p.jid)?;
    check_api_chat_visible(&state, &p.jid)?;
    Ok(Json(
        state
            .gateway
            .get_business_catalog(&p.jid, p.limit, p.after.as_deref())
            .await?,
    ))
}

pub(super) async fn handle_business_collections(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<BusinessListPayload>,
) -> Result<Json<BusinessPayload>, ApiError> {
    verify_bearer(&state, &headers)?;
    check_api_read(&state, &p.jid)?;
    check_api_chat_visible(&state, &p.jid)?;
    Ok(Json(
        state
            .gateway
            .get_business_collections(&p.jid, p.limit, p.after.as_deref())
            .await?,
    ))
}

pub(super) async fn handle_business_order(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<BusinessOrderPayload>,
) -> Result<Json<BusinessPayload>, ApiError> {
    verify_bearer(&state, &headers)?;
    check_api_read(&state, &p.jid)?;
    check_api_chat_visible(&state, &p.jid)?;
    Ok(Json(
        state
            .gateway
            .get_business_order(&p.jid, &p.order_id, &p.token)
            .await?,
    ))
}

#[derive(Deserialize)]
pub(super) struct CheckNumbersPayload {
    phones: Vec<String>,
}

pub(super) async fn handle_check_numbers(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(p): Json<CheckNumbersPayload>,
) -> Result<Json<Vec<NumberCheckResult>>, ApiError> {
    verify_bearer(&state, &headers)?;
    Ok(Json(state.gateway.check_numbers(&p.phones).await?))
}

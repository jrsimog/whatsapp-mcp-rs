//! Modular Axum HTTP + WebSocket + Streamable MCP control plane.

mod core_routes;
mod lock_routes;
mod pairing_ui;
mod payloads;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use axum::Json;
use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use serde::Serialize;

use crate::config::ToolsetsFilter;
use crate::domain::chat_lock::ChatLockHub;
use crate::domain::pairing::PairingHub;
use crate::domain::security::{
    BearerScope, INTERNAL_AUDITED_HEADER, SecurityPolicy, authenticate_bearer_scope,
    validate_reply_quote_isolation,
};
use crate::domain::telemetry::AuditLogger;
use crate::error::AppError;
use crate::mcp::server::WhatsAppMcpServer;
use crate::ports::gateway::WhatsAppGateway;
use crate::storage::sqlite::SqliteMessageStore;
use core_routes::{
    handle_auth_relink, handle_delete, handle_download, handle_edit, handle_fetch_history,
    handle_forward, handle_health, handle_list_groups, handle_mark_read, handle_react, handle_send,
    handle_send_audio, handle_send_poll, handle_stats, handle_update_apply, handle_update_check,
};
use lock_routes::{
    handle_locked_lock, handle_locked_request_unlock, handle_locked_status, handle_locked_verify,
    handle_unlock_page, handle_unlock_submit,
};
use pairing_ui::{handle_brand_logo, handle_qr_page, handle_qr_relink, handle_qr_ws};

pub use payloads::{
    DeletePayload, DownloadPayload, EditPayload, FetchHistoryPayload, ForwardPayload,
    MarkReadPayload, ReactPayload, RequestUnlockPayload, SendAudioPayload, SendPayload,
    SendPollPayload, StatsQuery, TokenQuery, VerifyUnlockPayload,
};

#[derive(Clone)]
pub struct ApiState {
    pub gateway: Arc<dyn WhatsAppGateway>,
    pub pairing: Arc<PairingHub>,
    pub chat_lock: Arc<ChatLockHub>,
    pub api_token: Option<String>,
    pub security: SecurityPolicy,
    pub store: Option<SqliteMessageStore>,
    pub audit: Option<Arc<AuditLogger>>,
}

#[derive(Debug, Serialize)]
struct ErrorBody {
    error: String,
}

#[derive(Debug)]
pub enum ApiError {
    App(AppError),
    Unauthorized,
    Forbidden(String),
}

impl ApiError {
    pub fn message(&self) -> String {
        match self {
            Self::Unauthorized => "missing or invalid bearer token".to_string(),
            Self::Forbidden(msg) => msg.clone(),
            Self::App(err) => err.to_string(),
        }
    }
}

impl From<AppError> for ApiError {
    fn from(err: AppError) -> Self {
        Self::App(err)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        match self {
            Self::Unauthorized => (
                StatusCode::UNAUTHORIZED,
                Json(ErrorBody {
                    error: "missing or invalid bearer token".to_string(),
                }),
            )
                .into_response(),
            Self::Forbidden(msg) => {
                (StatusCode::FORBIDDEN, Json(ErrorBody { error: msg })).into_response()
            }
            Self::App(err) => {
                let status = match &err {
                    AppError::Validation(_) => StatusCode::BAD_REQUEST,
                    AppError::NotFound(_) => StatusCode::NOT_FOUND,
                    AppError::Gateway(_) | AppError::Protocol(_) => StatusCode::BAD_GATEWAY,
                    AppError::Storage(_) | AppError::Io(_) => StatusCode::INTERNAL_SERVER_ERROR,
                };
                (
                    status,
                    Json(ErrorBody {
                        error: err.to_string(),
                    }),
                )
                    .into_response()
            }
        }
    }
}

/// Builds the Axum router with default permissive local options (for tests and local embedding).
pub fn build_router(gateway: Arc<dyn WhatsAppGateway>) -> Router {
    build_router_with_pairing(gateway, Arc::new(PairingHub::new()))
}

/// Builds the Axum router sharing an explicit `PairingHub`.
pub fn build_router_with_pairing(
    gateway: Arc<dyn WhatsAppGateway>,
    pairing: Arc<PairingHub>,
) -> Router {
    build_router_with_options(gateway, pairing, None, SecurityPolicy::default())
}

/// Builds the Axum router with full API bearer auth and `SecurityPolicy` enforcement.
pub fn build_router_with_options(
    gateway: Arc<dyn WhatsAppGateway>,
    pairing: Arc<PairingHub>,
    api_token: Option<String>,
    security: SecurityPolicy,
) -> Router {
    build_router_full(
        gateway,
        pairing,
        api_token,
        security,
        None,
        None,
        ToolsetsFilter::all(),
        PathBuf::from("./store"),
        false,
    )
}

/// Builds the full daemon router with `/api/*`, `/qr*`, `/unlock`, audit logging, and optional `/mcp` Streamable HTTP.
#[allow(clippy::too_many_arguments)]
pub fn build_router_full(
    gateway: Arc<dyn WhatsAppGateway>,
    pairing: Arc<PairingHub>,
    api_token: Option<String>,
    security: SecurityPolicy,
    store: Option<SqliteMessageStore>,
    audit: Option<Arc<AuditLogger>>,
    toolsets: ToolsetsFilter,
    store_dir: PathBuf,
    enable_http_mcp: bool,
) -> Router {
    build_router_full_with_chat_lock(
        gateway,
        pairing,
        Arc::new(ChatLockHub::new()),
        api_token,
        security,
        store,
        audit,
        toolsets,
        store_dir,
        enable_http_mcp,
    )
}

/// Builds the full daemon router sharing a specific [`ChatLockHub`] with the native adapter.
#[allow(clippy::too_many_arguments)]
pub fn build_router_full_with_chat_lock(
    gateway: Arc<dyn WhatsAppGateway>,
    pairing: Arc<PairingHub>,
    chat_lock: Arc<ChatLockHub>,
    api_token: Option<String>,
    security: SecurityPolicy,
    store: Option<SqliteMessageStore>,
    audit: Option<Arc<AuditLogger>>,
    toolsets: ToolsetsFilter,
    store_dir: PathBuf,
    enable_http_mcp: bool,
) -> Router {
    let state = ApiState {
        gateway: gateway.clone(),
        pairing,
        chat_lock,
        api_token,
        security: security.clone(),
        store: store.clone(),
        audit: audit.clone(),
    };

    let mut router = Router::new()
        .route("/api/health", get(handle_health))
        .route("/api/stats", get(handle_stats))
        .route("/api/auth/relink", post(handle_auth_relink))
        .route("/api/update/check", post(handle_update_check))
        .route("/api/update/apply", post(handle_update_apply))
        .route("/api/groups", get(handle_list_groups))
        .route("/api/send", post(handle_send))
        .route("/api/send-audio", post(handle_send_audio))
        .route("/api/send-poll", post(handle_send_poll))
        .route("/api/download", post(handle_download))
        .route("/api/react", post(handle_react))
        .route("/api/edit", post(handle_edit))
        .route("/api/delete", post(handle_delete))
        .route("/api/forward", post(handle_forward))
        .route("/api/mark-read", post(handle_mark_read))
        .route("/api/fetch-history", post(handle_fetch_history))
        .route("/api/locked/status", get(handle_locked_status))
        .route(
            "/api/locked/request-unlock",
            post(handle_locked_request_unlock),
        )
        .route("/api/locked/verify", post(handle_locked_verify))
        .route("/api/locked/lock", post(handle_locked_lock))
        .route("/assets/logo.png", get(handle_brand_logo))
        .route("/qr", get(handle_qr_page))
        .route("/qr/ws", get(handle_qr_ws))
        .route("/qr/relink", post(handle_qr_relink))
        .route(
            "/unlock",
            get(handle_unlock_page).post(handle_unlock_submit),
        );

    router = super::extended_api::mount_extended_routes(router);

    if enable_http_mcp && let Some(msg_store) = store {
        let ro_security = security.as_read_only_scoped();
        let shared_mcp_server = WhatsAppMcpServer::new_with_options(
            msg_store.clone(),
            gateway.clone(),
            security,
            toolsets.clone(),
            audit.clone(),
            "mcp-http".to_string(),
            store_dir.clone(),
        );
        let ro_mcp_server = WhatsAppMcpServer::new_with_options(
            msg_store,
            gateway,
            ro_security,
            toolsets,
            audit,
            "mcp-http-ro".to_string(),
            store_dir,
        );

        let full_config = StreamableHttpServerConfig::default()
            .with_json_response(true)
            .enforce_origin_validation();
        let ro_config = StreamableHttpServerConfig::default()
            .with_json_response(true)
            .enforce_origin_validation();

        let full_mcp_service = StreamableHttpService::new(
            move || Ok(shared_mcp_server.for_new_session()),
            Arc::new(LocalSessionManager::default()),
            full_config,
        );
        let ro_mcp_service = StreamableHttpService::new(
            move || Ok(ro_mcp_server.for_new_session()),
            Arc::new(LocalSessionManager::default()),
            ro_config,
        );

        let state_for_mcp = state.clone();
        let dispatch_mcp = move |req: Request| {
            let st = state_for_mcp.clone();
            let full_svc = full_mcp_service.clone();
            let ro_svc = ro_mcp_service.clone();
            async move {
                let scope = match verify_bearer(&st, req.headers()) {
                    Ok(s) => s,
                    Err(err) => return err.into_response(),
                };
                match scope {
                    BearerScope::Full => full_svc.handle(req).await.into_response(),
                    BearerScope::ReadOnly => ro_svc.handle(req).await.into_response(),
                }
            }
        };

        let protected_mcp = Router::new()
            .route("/mcp", any(dispatch_mcp.clone()))
            .route("/mcp/{*rest}", any(dispatch_mcp));
        router = router.merge(protected_mcp);
    }

    router
        .layer(middleware::from_fn_with_state(
            state.clone(),
            enforce_host_origin_mw,
        ))
        .with_state(state)
}

fn is_read_only_api_route(method: &Method, path: &str) -> bool {
    if *method == Method::GET {
        return true;
    }
    if *method != Method::POST {
        return false;
    }
    matches!(
        path,
        "/api/download"
            | "/api/poll/results"
            | "/api/group/info"
            | "/api/group/requests"
            | "/api/group/join"
            | "/api/contacts/check-numbers"
            | "/api/profile/picture"
            | "/api/business/catalog"
            | "/api/business/collections"
            | "/api/business/order"
            | "/api/newsletter/messages"
    )
}

async fn enforce_host_origin_mw(
    State(state): State<ApiState>,
    req: Request,
    next: Next,
) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok());
    let origin = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok());
    if let Err(err) = state
        .security
        .allowed_hosts
        .validate_http_headers(host, origin)
    {
        return (
            StatusCode::FORBIDDEN,
            Json(ErrorBody {
                error: err.to_string(),
            }),
        )
            .into_response();
    }
    let path = req.uri().path();
    if path.starts_with("/api/")
        && let Ok(BearerScope::ReadOnly) = verify_bearer(&state, req.headers())
        && !is_read_only_api_route(req.method(), path)
    {
        return (
            StatusCode::FORBIDDEN,
            Json(ErrorBody {
                error: "operation rejected: bearer token has read-only scope".to_string(),
            }),
        )
            .into_response();
    }
    next.run(req).await
}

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
    let (quoted_chats, any_locked) = store.find_quoted_message_chats(quoted_id)?;
    if any_locked && !state.chat_lock.is_unlocked() {
        return Err(ApiError::App(AppError::Validation(format!(
            "cross_chat_quote_blocked: quoted message '{quoted_id}' is not accessible"
        ))));
    }
    let target_candidates = store.resolve_jid_equivalents(target);
    validate_reply_quote_isolation(quoted_id, &quoted_chats, &target_candidates)?;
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

pub(in crate::daemon) fn check_api_chat_visible(
    state: &ApiState,
    chat_jid: &str,
) -> Result<(), ApiError> {
    if !state.chat_lock.is_unlocked()
        && state
            .store
            .as_ref()
            .and_then(|s| s.is_chat_locked(chat_jid).ok())
            .unwrap_or(false)
    {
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
    let _ = audit.log(
        "http-api",
        tool,
        target,
        outcome,
        latency_ms,
        detail.as_deref(),
    );
}

//! Axum router assembly, Streamable HTTP MCP mounting, and host/origin/scope middleware.

use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};

use super::core_routes::{
    handle_auth_relink, handle_delete, handle_download, handle_edit, handle_fetch_history,
    handle_forward, handle_health, handle_list_groups, handle_mark_read, handle_react, handle_send,
    handle_send_audio, handle_send_poll, handle_stats, handle_update_apply, handle_update_check,
};
use super::guards::verify_bearer;
use super::lock_routes::{
    handle_locked_lock, handle_locked_request_unlock, handle_locked_status, handle_locked_verify,
    handle_unlock_page, handle_unlock_submit,
};
use super::pairing_ui::{handle_brand_logo, handle_qr_page, handle_qr_relink, handle_qr_ws};
use super::{ApiState, ErrorBody};
use crate::config::ToolsetsFilter;
use crate::domain::chat_lock::ChatLockHub;
use crate::domain::pairing::PairingHub;
use crate::domain::security::{BearerScope, SecurityPolicy};
use crate::domain::telemetry::AuditLogger;
use crate::mcp::server::WhatsAppMcpServer;
use crate::ports::gateway::WhatsAppGateway;
use crate::storage::sqlite::SqliteMessageStore;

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
        presence_cooldown: Arc::new(crate::domain::presence::PresenceHub::new()),
        api_token,
        security: security.clone(),
        store: store.clone(),
        audit: audit.clone(),
    };

    let mut router = crate::daemon::extended_api::mount_extended_routes(build_core_router());
    if enable_http_mcp && let Some(msg_store) = store {
        router = router.merge(build_mcp_router(
            &state, msg_store, gateway, security, toolsets, audit, store_dir,
        ));
    }

    router
        .layer(middleware::from_fn_with_state(
            state.clone(),
            enforce_host_origin_mw,
        ))
        .with_state(state)
}

fn build_core_router() -> Router<ApiState> {
    Router::new()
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
        )
}

fn build_mcp_router(
    state: &ApiState,
    msg_store: SqliteMessageStore,
    gateway: Arc<dyn WhatsAppGateway>,
    security: SecurityPolicy,
    toolsets: ToolsetsFilter,
    audit: Option<Arc<AuditLogger>>,
    store_dir: PathBuf,
) -> Router<ApiState> {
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

    Router::new()
        .route("/mcp", any(dispatch_mcp.clone()))
        .route("/mcp/{*rest}", any(dispatch_mcp))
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
            | "/api/update/check"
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
            | "/api/presence"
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
        .and_then(|v| v.to_str().ok())
        .or_else(|| req.uri().authority().map(|a| a.as_str()));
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

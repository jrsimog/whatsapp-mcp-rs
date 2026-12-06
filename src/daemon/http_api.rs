use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use serde::{Deserialize, Serialize};
use tracing::debug;

use crate::config::ToolsetsFilter;
use crate::domain::pairing::{PairingHub, PairingTokenError, PairingUpdate, SocketLease};
use crate::domain::security::{INTERNAL_AUDITED_HEADER, SecurityPolicy, constant_time_eq};
use crate::domain::telemetry::AuditLogger;
use crate::error::AppError;
use crate::mcp::server::WhatsAppMcpServer;
use crate::ports::gateway::WhatsAppGateway;
use crate::storage::sqlite::SqliteMessageStore;

/// Shared application state for the daemon HTTP control API and browser QR pairing UI.
#[derive(Clone)]
pub struct ApiState {
    pub gateway: Arc<dyn WhatsAppGateway>,
    pub pairing: Arc<PairingHub>,
    pub api_token: Option<String>,
    pub security: SecurityPolicy,
    pub store: Option<SqliteMessageStore>,
    pub audit: Option<Arc<AuditLogger>>,
}

#[derive(Debug, Deserialize)]
pub struct SendPayload {
    pub recipient: String,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub media_path: Option<String>,
    #[serde(default)]
    pub reply_to_message_id: Option<String>,
    #[serde(default)]
    pub mentions: Option<Vec<String>>,
    #[serde(default)]
    pub typing_seconds: u8,
}

#[derive(Debug, Deserialize)]
pub struct SendPollPayload {
    pub recipient: String,
    pub question: String,
    pub options: Vec<String>,
    #[serde(default = "default_poll_selectable")]
    pub selectable_count: u32,
}

fn default_poll_selectable() -> u32 {
    1
}

#[derive(Debug, Deserialize)]
pub struct StatsQuery {
    #[serde(default = "default_window_hours")]
    pub window_hours: u64,
}

fn default_window_hours() -> u64 {
    24
}

#[derive(Debug, Deserialize)]
pub struct SendAudioPayload {
    pub recipient: String,
    pub media_path: String,
}

#[derive(Debug, Deserialize)]
pub struct DownloadPayload {
    pub message_id: String,
    pub chat_jid: String,
    #[serde(default)]
    pub transcribe: bool,
}

#[derive(Debug, Deserialize)]
pub struct ReactPayload {
    pub chat_jid: String,
    pub message_id: String,
    pub emoji: String,
    #[serde(default)]
    pub sender_jid: Option<String>,
    #[serde(default)]
    pub from_me: bool,
}

#[derive(Debug, Deserialize)]
pub struct EditPayload {
    pub chat_jid: String,
    pub message_id: String,
    pub new_text: String,
}

#[derive(Debug, Deserialize)]
pub struct DeletePayload {
    pub chat_jid: String,
    pub message_id: String,
    #[serde(default)]
    pub admin_sender_jid: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ForwardPayload {
    pub source_chat_jid: String,
    pub message_id: String,
    pub target_recipient: String,
}

#[derive(Debug, Deserialize)]
pub struct MarkReadPayload {
    pub chat_jid: String,
    pub message_ids: Vec<String>,
    #[serde(default)]
    pub sender_jid: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct FetchHistoryPayload {
    pub chat_jid: String,
    #[serde(default = "default_history_count")]
    pub count: u32,
}

fn default_history_count() -> u32 {
    25
}

#[derive(Debug, Deserialize)]
pub struct TokenQuery {
    #[serde(default)]
    pub token: String,
}

#[derive(Debug, Serialize)]
struct ErrorBody {
    error: String,
}

pub enum ApiError {
    App(AppError),
    Unauthorized,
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

/// Builds the full daemon router with `/api/*`, `/qr*`, audit logging, and optional `/mcp` Streamable HTTP.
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
    let state = ApiState {
        gateway: gateway.clone(),
        pairing,
        api_token,
        security: security.clone(),
        store: store.clone(),
        audit: audit.clone(),
    };

    let mut router = Router::new()
        .route("/api/health", get(handle_health))
        .route("/api/stats", get(handle_stats))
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
        .route("/qr", get(handle_qr_page))
        .route("/qr/ws", get(handle_qr_ws));

    if enable_http_mcp && let Some(msg_store) = store {
        let shared_mcp_server = WhatsAppMcpServer::new_with_options(
            msg_store,
            gateway,
            security,
            toolsets,
            audit,
            "mcp-http".to_string(),
            store_dir,
        );

        let config = StreamableHttpServerConfig::default()
            .with_json_response(true)
            .enforce_origin_validation();

        let mcp_service = StreamableHttpService::new(
            move || Ok(shared_mcp_server.clone()),
            Arc::new(LocalSessionManager::default()),
            config,
        );

        let protected_mcp =
            Router::new()
                .nest_service("/mcp", mcp_service)
                .layer(middleware::from_fn_with_state(
                    state.clone(),
                    require_bearer_mw,
                ));
        router = router.merge(protected_mcp);
    }

    router.with_state(state)
}

async fn require_bearer_mw(State(state): State<ApiState>, req: Request, next: Next) -> Response {
    if let Err(err) = verify_bearer(&state, req.headers()) {
        return err.into_response();
    }
    next.run(req).await
}

fn verify_bearer(state: &ApiState, headers: &HeaderMap) -> Result<(), ApiError> {
    let Some(ref expected) = state.api_token else {
        return Ok(());
    };
    let supplied = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| raw.strip_prefix("Bearer "))
        .map(str::trim);

    match supplied {
        Some(tok) if !expected.is_empty() && constant_time_eq(expected, tok) => Ok(()),
        _ => Err(ApiError::Unauthorized),
    }
}

async fn handle_health(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    verify_bearer(&state, &headers)?;
    let health = state.gateway.health().await?;
    Ok(Json(health))
}

async fn handle_stats(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Query(query): Query<StatsQuery>,
) -> Result<impl IntoResponse, ApiError> {
    verify_bearer(&state, &headers)?;
    let stats = state.gateway.usage_stats(query.window_hours).await?;
    Ok(Json(stats))
}

async fn handle_list_groups(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    verify_bearer(&state, &headers)?;
    let mut groups = state.gateway.list_groups().await?;
    if state.security.allowed_chats.is_some() {
        groups.retain(|g| {
            let candidates = resolve_candidates(&state, &g.jid);
            state.security.is_any_chat_allowed(&candidates)
        });
    }
    Ok(Json(groups))
}

fn resolve_candidates(state: &ApiState, raw_jid: &str) -> Vec<String> {
    match state.store {
        Some(ref store) => store.resolve_jid_equivalents(raw_jid),
        None => vec![raw_jid.trim().to_string()],
    }
}

fn check_api_read(state: &ApiState, chat_jid: &str) -> Result<(), ApiError> {
    let candidates = resolve_candidates(state, chat_jid);
    state
        .security
        .check_chat_read_candidates(chat_jid, &candidates)
        .map_err(ApiError::from)
}

fn check_api_write(state: &ApiState, target: &str) -> Result<(), ApiError> {
    let candidates = resolve_candidates(state, target);
    state
        .security
        .check_write_candidates(Some(target), &candidates)
        .map_err(ApiError::from)
}

fn audit_http_mutation<T>(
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

async fn handle_send(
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

    let res: Result<_, ApiError> = async {
        check_api_write(&state, &payload.recipient)?;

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
            (Some(path), caption) => {
                let canon = state.security.check_send_file_allowed(path)?;
                let safe = canon.to_string_lossy().to_string();
                Ok(state
                    .gateway
                    .send_file(&payload.recipient, &safe, caption)
                    .await?)
            }
            (None, Some(text)) => {
                let mentions = payload.mentions.unwrap_or_default();
                Ok(state
                    .gateway
                    .send_text(
                        &payload.recipient,
                        text,
                        payload.reply_to_message_id.as_deref(),
                        &mentions,
                        payload.typing_seconds,
                    )
                    .await?)
            }
            (None, None) => Err(AppError::Validation(
                "either 'message' or 'media_path' must be provided".to_string(),
            )
            .into()),
        }
    }
    .await;

    audit_http_mutation(&state, &headers, tool_name, Some(&target), start, &res);
    Ok(Json(res?))
}

async fn handle_send_audio(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<SendAudioPayload>,
) -> Result<impl IntoResponse, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = payload.recipient.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &payload.recipient)?;
        let canon = state
            .security
            .check_send_file_allowed(&payload.media_path)?;
        let safe = canon.to_string_lossy().to_string();
        Ok(state.gateway.send_audio(&payload.recipient, &safe).await?)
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

async fn handle_send_poll(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<SendPollPayload>,
) -> Result<impl IntoResponse, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = payload.recipient.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &payload.recipient)?;
        Ok(state
            .gateway
            .send_poll(
                &payload.recipient,
                &payload.question,
                &payload.options,
                payload.selectable_count,
            )
            .await?)
    }
    .await;
    audit_http_mutation(&state, &headers, "send_poll", Some(&target), start, &res);
    Ok(Json(res?))
}

async fn handle_download(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<DownloadPayload>,
) -> Result<impl IntoResponse, ApiError> {
    verify_bearer(&state, &headers)?;
    check_api_read(&state, &payload.chat_jid)?;
    let result = state
        .gateway
        .download_media(&payload.message_id, &payload.chat_jid, payload.transcribe)
        .await?;
    Ok(Json(result))
}

async fn handle_react(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<ReactPayload>,
) -> Result<impl IntoResponse, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = payload.chat_jid.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &payload.chat_jid)?;
        Ok(state
            .gateway
            .react_message(
                &payload.chat_jid,
                &payload.message_id,
                &payload.emoji,
                payload.sender_jid.as_deref(),
                payload.from_me,
            )
            .await?)
    }
    .await;
    audit_http_mutation(
        &state,
        &headers,
        "react_message",
        Some(&target),
        start,
        &res,
    );
    Ok(Json(res?))
}

async fn handle_edit(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<EditPayload>,
) -> Result<impl IntoResponse, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = payload.chat_jid.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &payload.chat_jid)?;
        Ok(state
            .gateway
            .edit_message(&payload.chat_jid, &payload.message_id, &payload.new_text)
            .await?)
    }
    .await;
    audit_http_mutation(&state, &headers, "edit_message", Some(&target), start, &res);
    Ok(Json(res?))
}

async fn handle_delete(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<DeletePayload>,
) -> Result<impl IntoResponse, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = payload.chat_jid.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &payload.chat_jid)?;
        Ok(state
            .gateway
            .delete_message(
                &payload.chat_jid,
                &payload.message_id,
                payload.admin_sender_jid.as_deref(),
            )
            .await?)
    }
    .await;
    audit_http_mutation(
        &state,
        &headers,
        "delete_message",
        Some(&target),
        start,
        &res,
    );
    Ok(Json(res?))
}

async fn handle_forward(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<ForwardPayload>,
) -> Result<impl IntoResponse, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = payload.target_recipient.clone();
    let res: Result<_, ApiError> = async {
        check_api_read(&state, &payload.source_chat_jid)?;
        check_api_write(&state, &payload.target_recipient)?;
        Ok(state
            .gateway
            .forward_message(
                &payload.source_chat_jid,
                &payload.message_id,
                &payload.target_recipient,
            )
            .await?)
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

async fn handle_mark_read(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<MarkReadPayload>,
) -> Result<impl IntoResponse, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = payload.chat_jid.clone();
    let res: Result<_, ApiError> = async {
        check_api_write(&state, &payload.chat_jid)?;
        Ok(state
            .gateway
            .mark_read(
                &payload.chat_jid,
                &payload.message_ids,
                payload.sender_jid.as_deref(),
            )
            .await?)
    }
    .await;
    audit_http_mutation(&state, &headers, "mark_read", Some(&target), start, &res);
    Ok(Json(res?))
}

async fn handle_fetch_history(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(payload): Json<FetchHistoryPayload>,
) -> Result<impl IntoResponse, ApiError> {
    let start = Instant::now();
    verify_bearer(&state, &headers)?;
    let target = payload.chat_jid.clone();
    let res: Result<_, ApiError> = async {
        check_api_read(&state, &payload.chat_jid)?;
        Ok(state
            .gateway
            .fetch_history(&payload.chat_jid, payload.count)
            .await?)
    }
    .await;
    audit_http_mutation(
        &state,
        &headers,
        "fetch_history",
        Some(&target),
        start,
        &res,
    );
    Ok(Json(res?))
}

fn no_store_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers
}

async fn handle_qr_page(
    State(state): State<ApiState>,
    Query(query): Query<TokenQuery>,
) -> Response {
    let headers = no_store_headers();
    match state.pairing.validate_token(&query.token) {
        Ok(()) => (headers, Html(PAIRING_HTML)).into_response(),
        Err(PairingTokenError::AlreadyCompleted) => {
            (StatusCode::GONE, headers, Html(ALREADY_LINKED_HTML)).into_response()
        }
        Err(PairingTokenError::InvalidToken | PairingTokenError::SocketAlreadyActive) => {
            (StatusCode::FORBIDDEN, headers, Html(INVALID_TOKEN_HTML)).into_response()
        }
    }
}

async fn handle_qr_ws(
    State(state): State<ApiState>,
    Query(query): Query<TokenQuery>,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    let lease = match state.pairing.try_acquire_socket(&query.token) {
        Ok(lease) => lease,
        Err(PairingTokenError::InvalidToken) => {
            return (StatusCode::FORBIDDEN, "invalid pairing token").into_response();
        }
        Err(PairingTokenError::AlreadyCompleted) => {
            return (StatusCode::GONE, "pairing already completed").into_response();
        }
        Err(PairingTokenError::SocketAlreadyActive) => {
            return (
                StatusCode::CONFLICT,
                "another pairing window already holds the exclusive socket",
            )
                .into_response();
        }
    };

    match ws {
        Ok(ws) => {
            let hub = state.pairing.clone();
            ws.on_upgrade(move |socket| serve_pairing_socket(socket, hub, lease))
        }
        Err(rejection) => rejection.into_response(),
    }
}

async fn serve_pairing_socket(mut socket: WebSocket, hub: Arc<PairingHub>, _lease: SocketLease) {
    let mut rx = hub.subscribe();
    let initial = rx.borrow_and_update().clone();
    if send_pairing_update(&mut socket, &initial).await.is_err() {
        return;
    }
    if matches!(initial, PairingUpdate::Connected { .. }) {
        let _ = socket.send(WsMessage::Close(None)).await;
        return;
    }

    loop {
        tokio::select! {
            changed = rx.changed() => {
                if changed.is_err() {
                    break;
                }
                let update = rx.borrow_and_update().clone();
                let is_connected = matches!(update, PairingUpdate::Connected { .. });
                if send_pairing_update(&mut socket, &update).await.is_err() {
                    break;
                }
                if is_connected {
                    let _ = socket.send(WsMessage::Close(None)).await;
                    break;
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(WsMessage::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(err)) => {
                        debug!("pairing websocket error: {err}");
                        break;
                    }
                }
            }
        }
    }
}

async fn send_pairing_update(socket: &mut WebSocket, update: &PairingUpdate) -> Result<(), ()> {
    let json = serde_json::to_string(update).map_err(|_| ())?;
    socket
        .send(WsMessage::Text(json.into()))
        .await
        .map_err(|_| ())
}

const PAIRING_HTML: &str = r#"<!DOCTYPE html>
<html lang="es">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>WhatsApp MCP - Vincular dispositivo</title>
  <style>
    :root {
      color-scheme: dark;
      --bg: #0b1220;
      --card: #111b2e;
      --border: #1e293b;
      --text: #e2e8f0;
      --muted: #94a3b8;
      --ok: #22c55e;
      --ok-bg: rgba(34, 197, 94, 0.14);
      --warn: #f59e0b;
    }
    * { box-sizing: border-box; margin: 0; padding: 0; }
    body {
      min-height: 100vh;
      display: grid;
      place-items: center;
      padding: 16px;
      background: radial-gradient(circle at top, #13223a 0%, var(--bg) 70%);
      color: var(--text);
      font-family: system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
    }
    .card {
      width: 100%;
      max-width: 340px;
      background: var(--card);
      border: 1px solid var(--border);
      border-radius: 16px;
      padding: 20px 18px;
      box-shadow: 0 20px 50px rgba(0, 0, 0, 0.45);
      text-align: center;
      display: flex;
      flex-direction: column;
      align-items: center;
      gap: 14px;
    }
    h1 {
      font-size: 16px;
      font-weight: 600;
      letter-spacing: -0.01em;
    }
    .sub {
      font-size: 12.5px;
      color: var(--muted);
      line-height: 1.45;
    }
    .qr-frame {
      width: 196px;
      height: 196px;
      padding: 8px;
      border-radius: 12px;
      background: #ffffff;
      display: grid;
      place-items: center;
      overflow: hidden;
    }
    .qr-frame svg {
      width: 180px;
      height: 180px;
      display: block;
    }
    .ok-box {
      width: 196px;
      height: 196px;
      border-radius: 12px;
      background: var(--ok-bg);
      border: 1.5px solid var(--ok);
      display: flex;
      flex-direction: column;
      align-items: center;
      justify-content: center;
      gap: 8px;
      color: var(--ok);
    }
    .ok-badge {
      font-size: 44px;
      font-weight: 800;
      letter-spacing: 0.08em;
      line-height: 1;
    }
    .status {
      font-size: 12px;
      color: var(--muted);
      min-height: 18px;
    }
    .status.ok { color: var(--ok); font-weight: 600; }
    .status.warn { color: var(--warn); }
  </style>
</head>
<body>
  <main class="card">
    <h1>WhatsApp -> Dispositivos vinculados</h1>
    <p class="sub" id="subtitle">Escanea este QR compacto. Esta ventana se cierra automáticamente al conectar.</p>
    <div id="slot" class="qr-frame">
      <span style="color:#475569;font-size:12px;">Cargando QR...</span>
    </div>
    <p id="status" class="status">Conectando socket exclusivo...</p>
  </main>
  <script>
    (function () {
      const slot = document.getElementById("slot");
      const statusEl = document.getElementById("status");
      const subtitleEl = document.getElementById("subtitle");
      const params = new URLSearchParams(window.location.search);
      const token = params.get("token") || "";
      let timerId = null;
      let completed = false;

      function clearTimer() {
        if (timerId) {
          clearInterval(timerId);
          timerId = null;
        }
      }

      function startCountdown(secs) {
        clearTimer();
        let remaining = Number(secs) || 0;
        const render = () => {
          statusEl.className = "status";
          statusEl.textContent = remaining > 0
            ? "Expira en " + remaining + "s"
            : "Rotando QR...";
        };
        render();
        timerId = setInterval(() => {
          remaining = Math.max(0, remaining - 1);
          render();
        }, 1000);
      }

      function showConnected(jid) {
        completed = true;
        clearTimer();
        slot.className = "ok-box";
        slot.innerHTML = '<div class="ok-badge">OK</div><div style="font-size:12px;font-weight:600;">Conectado</div>';
        subtitleEl.textContent = jid ? "Sesión activa: " + jid : "Dispositivo vinculado correctamente.";
        statusEl.className = "status ok";
        statusEl.textContent = "Cerrando ventana...";
        setTimeout(() => {
          window.close();
          statusEl.textContent = "OK. Puedes cerrar esta ventana.";
        }, 1600);
      }

      if (!token) {
        statusEl.className = "status warn";
        statusEl.textContent = "Falta el token de vinculación.";
        return;
      }

      const proto = window.location.protocol === "https:" ? "wss:" : "ws:";
      const wsUrl = proto + "//" + window.location.host + "/qr/ws?token=" + encodeURIComponent(token);
      const ws = new WebSocket(wsUrl);

      ws.onmessage = (ev) => {
        try {
          const msg = JSON.parse(ev.data);
          if (msg.type === "qr") {
            slot.className = "qr-frame";
            slot.innerHTML = msg.svg;
            startCountdown(msg.timeout_secs);
          } else if (msg.type === "connected") {
            showConnected(msg.jid);
            ws.close();
          } else if (msg.type === "expired") {
            clearTimer();
            slot.className = "qr-frame";
            slot.innerHTML = '<span style="color:#64748b;font-size:12px;">QR expirado</span>';
            statusEl.className = "status warn";
            statusEl.textContent = "Esperando nuevo código o reconexión...";
          }
        } catch (err) {
          statusEl.className = "status warn";
          statusEl.textContent = "Error procesando actualización";
        }
      };

      ws.onclose = () => {
        if (!completed) {
          clearTimer();
          statusEl.className = "status warn";
          statusEl.textContent = "Socket cerrado (sesión activa en otra ventana o finalizada).";
        }
      };
    })();
  </script>
</body>
</html>
"#;

const INVALID_TOKEN_HTML: &str = r#"<!DOCTYPE html>
<html lang="es"><body style="font-family:system-ui;background:#0b1220;color:#e2e8f0;display:grid;place-items:center;min-height:100vh;margin:0;">
<div style="padding:20px;border:1px solid #334155;border-radius:12px;max-width:320px;text-align:center;">
<h2 style="font-size:16px;margin:0 0 8px;">Enlace inválido o expirado</h2>
<p style="font-size:13px;color:#94a3b8;margin:0;">Vuelve a ejecutar <code>whatsapp-mcp</code> para generar un enlace nuevo.</p>
</div></body></html>"#;

const ALREADY_LINKED_HTML: &str = r#"<!DOCTYPE html>
<html lang="es"><body style="font-family:system-ui;background:#0b1220;color:#22c55e;display:grid;place-items:center;min-height:100vh;margin:0;">
<div style="padding:24px;border:1px solid #22c55e;border-radius:12px;max-width:320px;text-align:center;">
<div style="font-size:40px;font-weight:800;margin-bottom:6px;">OK</div>
<p style="font-size:13px;color:#cbd5e1;margin:0;">WhatsApp ya está vinculado. Puedes cerrar esta ventana.</p>
</div></body></html>"#;

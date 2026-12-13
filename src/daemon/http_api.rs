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
use crate::domain::chat_lock::{
    BROWSER_TOKEN_TTL_SECS, CHAT_LOCK_META_KEY, ChatLockHub, DEFAULT_UNLOCK_TTL_SECS,
    MAX_UNLOCK_TTL_SECS, MIN_UNLOCK_TTL_SECS, StoredSecretCode,
};
use crate::domain::models::LockedChatsStatus;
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
    pub chat_lock: Arc<ChatLockHub>,
    pub api_token: Option<String>,
    pub security: SecurityPolicy,
    pub store: Option<SqliteMessageStore>,
    pub audit: Option<Arc<AuditLogger>>,
}

#[derive(Debug, Deserialize)]
pub struct RequestUnlockPayload {
    #[serde(default = "default_unlock_ttl")]
    pub ttl_seconds: u64,
    #[serde(default)]
    pub wait_seconds: u64,
    #[serde(default = "default_true")]
    pub open_browser: bool,
}

fn default_unlock_ttl() -> u64 {
    DEFAULT_UNLOCK_TTL_SECS
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
pub struct VerifyUnlockPayload {
    pub code: String,
    #[serde(default)]
    pub ttl_seconds: Option<u64>,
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
    #[serde(default)]
    pub lang: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UiLang {
    Es,
    En,
}

impl UiLang {
    fn code(self) -> &'static str {
        match self {
            Self::Es => "es",
            Self::En => "en",
        }
    }

    fn parse_tag(raw: &str) -> Option<Self> {
        let primary = raw
            .trim()
            .split([',', ';'])
            .next()
            .unwrap_or("")
            .trim()
            .split(['-', '_', '.'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        match primary.as_str() {
            "es" => Some(Self::Es),
            "en" => Some(Self::En),
            _ => None,
        }
    }

    fn detect(
        explicit_param: Option<&str>,
        accept_language: Option<&str>,
        env_locale: Option<&str>,
    ) -> Self {
        if let Some(lang) = explicit_param.and_then(Self::parse_tag) {
            return lang;
        }
        if let Some(header) = accept_language {
            for part in header.split(',') {
                if let Some(lang) = Self::parse_tag(part) {
                    return lang;
                }
            }
        }
        if let Some(lang) = env_locale.and_then(Self::parse_tag) {
            return lang;
        }
        Self::En
    }

    fn from_request(headers: &HeaderMap, explicit_param: Option<&str>) -> Self {
        let accept = headers
            .get(header::ACCEPT_LANGUAGE)
            .and_then(|v| v.to_str().ok());
        let env_locale = std::env::var("LC_ALL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                std::env::var("LC_MESSAGES")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .or_else(|| std::env::var("LANG").ok().filter(|s| !s.trim().is_empty()));
        Self::detect(explicit_param, accept, env_locale.as_deref())
    }
}

#[derive(Debug, Serialize)]
struct ErrorBody {
    error: String,
}

#[derive(Debug)]
pub enum ApiError {
    App(AppError),
    Unauthorized,
}

impl ApiError {
    pub fn message(&self) -> String {
        match self {
            Self::Unauthorized => "missing or invalid bearer token".to_string(),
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
        .route(
            "/unlock",
            get(handle_unlock_page).post(handle_unlock_submit),
        );

    router = super::extended_api::mount_extended_routes(router);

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

pub(super) fn verify_bearer(state: &ApiState, headers: &HeaderMap) -> Result<(), ApiError> {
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
    if !state.chat_lock.is_unlocked()
        && let Some(ref store) = state.store
    {
        groups.retain(|g| !store.is_chat_locked(&g.jid).unwrap_or(false));
    }
    Ok(Json(groups))
}

fn resolve_candidates(state: &ApiState, raw_jid: &str) -> Vec<String> {
    match state.store {
        Some(ref store) => store.resolve_jid_equivalents(raw_jid),
        None => vec![raw_jid.trim().to_string()],
    }
}

pub(super) fn check_api_read(state: &ApiState, chat_jid: &str) -> Result<(), ApiError> {
    let candidates = resolve_candidates(state, chat_jid);
    state
        .security
        .check_chat_read_candidates(chat_jid, &candidates)
        .map_err(ApiError::from)
}

pub(super) fn check_api_write(state: &ApiState, target: &str) -> Result<(), ApiError> {
    let candidates = resolve_candidates(state, target);
    state
        .security
        .check_write_candidates(Some(target), &candidates)
        .map_err(ApiError::from)
}

pub(super) fn check_api_chat_visible(state: &ApiState, chat_jid: &str) -> Result<(), ApiError> {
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

pub(super) fn audit_http_mutation<T>(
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
        check_api_chat_visible(&state, &payload.recipient)?;
        state.security.check_outbound_rate_limit()?;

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
        check_api_chat_visible(&state, &payload.recipient)?;
        state.security.check_outbound_rate_limit()?;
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
        check_api_chat_visible(&state, &payload.recipient)?;
        state.security.check_outbound_rate_limit()?;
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
    check_api_chat_visible(&state, &payload.chat_jid)?;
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
        check_api_chat_visible(&state, &payload.chat_jid)?;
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
        check_api_chat_visible(&state, &payload.chat_jid)?;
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
        check_api_chat_visible(&state, &payload.chat_jid)?;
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
        check_api_chat_visible(&state, &payload.source_chat_jid)?;
        check_api_write(&state, &payload.target_recipient)?;
        check_api_chat_visible(&state, &payload.target_recipient)?;
        state.security.check_outbound_rate_limit()?;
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
        check_api_chat_visible(&state, &payload.chat_jid)?;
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
        check_api_chat_visible(&state, &payload.chat_jid)?;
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

async fn handle_locked_status(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<LockedChatsStatus>, ApiError> {
    verify_bearer(&state, &headers)?;
    Ok(Json(state.gateway.locked_chats_status().await?))
}

async fn handle_locked_request_unlock(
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

async fn handle_locked_verify(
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

async fn handle_locked_lock(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<crate::domain::models::ActionResult>, ApiError> {
    verify_bearer(&state, &headers)?;
    Ok(Json(state.gateway.lock_chats_session().await?))
}

async fn handle_unlock_page(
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
    (headers, Html(render_unlock_page_html(lang))).into_response()
}

async fn handle_unlock_submit(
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
                "expired": true,
                "error": "invalid or expired unlock token"
            })),
        )
            .into_response();
    }
    if let Some(ttl) = payload.ttl_seconds
        && !(MIN_UNLOCK_TTL_SECS..=MAX_UNLOCK_TTL_SECS).contains(&ttl)
    {
        let err_msg = match lang {
            UiLang::Es => "La duración debe estar entre 3 y 15 minutos.",
            UiLang::En => "Duration must be between 3 and 15 minutes.",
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

const BRAND_LOGO_PNG: &[u8] = include_bytes!("../../docs/assets/logo.png");

async fn handle_brand_logo() -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=86400"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    (headers, BRAND_LOGO_PNG).into_response()
}

fn no_store_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers
}

async fn handle_qr_page(
    State(state): State<ApiState>,
    req_headers: HeaderMap,
    Query(query): Query<TokenQuery>,
) -> Response {
    let headers = no_store_headers();
    let lang = UiLang::from_request(&req_headers, query.lang.as_deref());
    match state.pairing.validate_token(&query.token) {
        Ok(()) => (headers, Html(render_pairing_html(lang))).into_response(),
        Err(PairingTokenError::AlreadyCompleted) => (
            StatusCode::GONE,
            headers,
            Html(render_already_linked_html(lang)),
        )
            .into_response(),
        Err(PairingTokenError::InvalidToken | PairingTokenError::SocketAlreadyActive) => (
            StatusCode::FORBIDDEN,
            headers,
            Html(render_invalid_token_html(lang)),
        )
            .into_response(),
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

fn render_pairing_html(lang: UiLang) -> String {
    let (title, heading, subtitle, loading, connecting) = match lang {
        UiLang::Es => (
            "WhatsApp MCP - Vincular dispositivo",
            "WhatsApp -> Dispositivos vinculados",
            "Escanea este QR compacto. Esta ventana se cierra automáticamente al conectar.",
            "Cargando QR...",
            "Conectando socket exclusivo...",
        ),
        UiLang::En => (
            "WhatsApp MCP - Link device",
            "WhatsApp -> Linked Devices",
            "Scan this compact QR code. This window closes automatically once connected.",
            "Loading QR...",
            "Connecting exclusive socket...",
        ),
    };
    PAIRING_HTML
        .replace("__LANG__", lang.code())
        .replace("__TITLE__", title)
        .replace("__HEADING__", heading)
        .replace("__SUBTITLE__", subtitle)
        .replace("__LOADING__", loading)
        .replace("__CONNECTING__", connecting)
}

fn render_status_card_html(lang: UiLang, is_ok: bool, title: &str, body_html: &str) -> String {
    let (accent, border, title_html) = if is_ok {
        (
            "#22c55e",
            "#22c55e",
            format!(
                "<div style=\"font-size:38px;font-weight:800;margin-bottom:6px;\">{title}</div>"
            ),
        )
    } else {
        (
            "#e2e8f0",
            "#334155",
            format!("<h2 style=\"font-size:16px;margin:0 0 8px;\">{title}</h2>"),
        )
    };
    format!(
        "<!DOCTYPE html>\n<html lang=\"{}\"><head><meta charset=\"utf-8\" /><link rel=\"icon\" type=\"image/png\" href=\"/assets/logo.png\" /></head><body style=\"font-family:system-ui;background:#0b1220;color:{accent};display:grid;place-items:center;min-height:100vh;margin:0;\"><div style=\"padding:24px;border:1px solid {border};border-radius:12px;max-width:320px;text-align:center;\"><img src=\"/assets/logo.png\" alt=\"whatsapp-mcp-rs logo\" style=\"width:68px;height:auto;display:block;margin:0 auto 12px;\" />{title_html}<p style=\"font-size:13px;color:#cbd5e1;margin:0;\">{body_html}</p></div></body></html>",
        lang.code()
    )
}

fn render_invalid_token_html(lang: UiLang) -> String {
    match lang {
        UiLang::Es => render_status_card_html(
            lang,
            false,
            "Enlace inválido o expirado",
            "Vuelve a ejecutar <code>whatsapp-mcp-rs</code> para generar un enlace nuevo.",
        ),
        UiLang::En => render_status_card_html(
            lang,
            false,
            "Invalid or expired link",
            "Run <code>whatsapp-mcp-rs</code> again to generate a new pairing link.",
        ),
    }
}

fn render_already_linked_html(lang: UiLang) -> String {
    match lang {
        UiLang::Es => render_status_card_html(
            lang,
            true,
            "OK",
            "WhatsApp ya está vinculado. Puedes cerrar esta ventana.",
        ),
        UiLang::En => render_status_card_html(
            lang,
            true,
            "OK",
            "WhatsApp is already linked. You can close this window.",
        ),
    }
}

fn render_unlock_already_done_html(lang: UiLang) -> String {
    match lang {
        UiLang::Es => render_status_card_html(
            lang,
            true,
            "OK",
            "Los chats restringidos ya están desbloqueados temporalmente. Puedes cerrar esta ventana.",
        ),
        UiLang::En => render_status_card_html(
            lang,
            true,
            "OK",
            "Restricted chats are already temporarily unlocked. You can close this window.",
        ),
    }
}

fn render_unlock_invalid_token_html(lang: UiLang) -> String {
    match lang {
        UiLang::Es => render_status_card_html(
            lang,
            false,
            "Enlace inválido o expirado",
            "Solicita un nuevo desbloqueo o ejecuta <code>whatsapp-mcp-rs unlock</code>.",
        ),
        UiLang::En => render_status_card_html(
            lang,
            false,
            "Invalid or expired link",
            "Request a new unlock window or run <code>whatsapp-mcp-rs unlock</code>.",
        ),
    }
}

fn render_unlock_page_html(lang: UiLang) -> String {
    let (
        title,
        heading,
        subtitle,
        group_aria,
        code_label,
        show_aria,
        show_title,
        ttl_label,
        ttl_aria,
        custom_label,
        slider_aria,
        submit_label,
        expired_title,
        expired_sub,
    ) = match lang {
        UiLang::Es => (
            "Desbloquear chats restringidos",
            "Chats restringidos",
            "Abrir esta ventana no implica que existan chats ocultos. Solo la clave real habilita acceso local.",
            "Desbloquear chats restringidos",
            "Código secreto",
            "Mostrar código secreto",
            "Mostrar código",
            "Tiempo visible",
            "Duración de visibilidad",
            "Personalizado",
            "Duración personalizada en minutos",
            "Desbloquear",
            "Enlace expirado",
            "Esta ventana venció por seguridad. Solicita un nuevo desbloqueo para continuar.",
        ),
        UiLang::En => (
            "Unlock restricted chats",
            "Restricted chats",
            "Opening this window does not imply hidden chats exist. Only the real code enables local access.",
            "Unlock restricted chats",
            "Secret code",
            "Show secret code",
            "Show code",
            "Visible duration",
            "Visibility duration",
            "Custom",
            "Custom duration in minutes",
            "Unlock",
            "Link expired",
            "This window expired for security. Request a new unlock window to continue.",
        ),
    };
    UNLOCK_PAGE_HTML
        .replace("__LANG__", lang.code())
        .replace("__TITLE__", title)
        .replace("__HEADING__", heading)
        .replace("__SUBTITLE__", subtitle)
        .replace("__GROUP_ARIA__", group_aria)
        .replace("__CODE_LABEL__", code_label)
        .replace("__SHOW_ARIA__", show_aria)
        .replace("__SHOW_TITLE__", show_title)
        .replace("__TTL_LABEL__", ttl_label)
        .replace("__TTL_ARIA__", ttl_aria)
        .replace("__CUSTOM_LABEL__", custom_label)
        .replace("__SLIDER_ARIA__", slider_aria)
        .replace("__SUBMIT_LABEL__", submit_label)
        .replace("__EXPIRED_TITLE__", expired_title)
        .replace("__EXPIRED_SUB__", expired_sub)
        .replace("__TOKEN_TTL_SECS__", &BROWSER_TOKEN_TTL_SECS.to_string())
}

const PAIRING_HTML: &str = r#"<!DOCTYPE html>
<html lang="__LANG__">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>__TITLE__</title>
  <link rel="icon" type="image/png" href="/assets/logo.png" />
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
    .brand-logo {
      width: 84px;
      height: auto;
      display: block;
      margin: 0 auto 2px;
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
    <img class="brand-logo" src="/assets/logo.png" alt="whatsapp-mcp-rs logo" />
    <h1>__HEADING__</h1>
    <p class="sub" id="subtitle">__SUBTITLE__</p>
    <div id="slot" class="qr-frame">
      <span style="color:#475569;font-size:12px;">__LOADING__</span>
    </div>
    <p id="status" class="status">__CONNECTING__</p>
  </main>
  <script>
    (function () {
      const LANG = (document.documentElement.lang || (navigator.language || "en")).toLowerCase().startsWith("es") ? "es" : "en";
      const T = LANG === "es" ? {
        expires: (s) => "Expira en " + s + "s",
        rotating: "Rotando QR...",
        connected: "Conectado",
        activeSession: (j) => "Sesión activa: " + j,
        linkedOk: "Dispositivo vinculado correctamente.",
        closing: "Cerrando ventana...",
        canClose: "OK. Puedes cerrar esta ventana.",
        missingToken: "Falta el token de vinculación.",
        qrExpired: "QR expirado",
        waitingReconnect: "Esperando nuevo código o reconexión...",
        parseError: "Error procesando actualización",
        socketClosed: "Socket cerrado (sesión activa en otra ventana o finalizada)."
      } : {
        expires: (s) => "Expires in " + s + "s",
        rotating: "Rotating QR...",
        connected: "Connected",
        activeSession: (j) => "Active session: " + j,
        linkedOk: "Device linked successfully.",
        closing: "Closing window...",
        canClose: "OK. You can close this window.",
        missingToken: "Missing pairing token.",
        qrExpired: "QR expired",
        waitingReconnect: "Waiting for a new code or reconnection...",
        parseError: "Error processing update",
        socketClosed: "Socket closed (session active in another window or completed)."
      };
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
          statusEl.textContent = remaining > 0 ? T.expires(remaining) : T.rotating;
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
        slot.innerHTML = '<div class="ok-badge">OK</div><div style="font-size:12px;font-weight:600;">' + T.connected + '</div>';
        subtitleEl.textContent = jid ? T.activeSession(jid) : T.linkedOk;
        statusEl.className = "status ok";
        statusEl.textContent = T.closing;
        setTimeout(() => {
          window.close();
          statusEl.textContent = T.canClose;
        }, 1600);
      }

      if (!token) {
        statusEl.className = "status warn";
        statusEl.textContent = T.missingToken;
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
            slot.innerHTML = '<span style="color:#64748b;font-size:12px;">' + T.qrExpired + '</span>';
            statusEl.className = "status warn";
            statusEl.textContent = T.waitingReconnect;
          }
        } catch (err) {
          statusEl.className = "status warn";
          statusEl.textContent = T.parseError;
        }
      };

      ws.onclose = () => {
        if (!completed) {
          clearTimer();
          statusEl.className = "status warn";
          statusEl.textContent = T.socketClosed;
        }
      };
    })();
  </script>
</body>
</html>
"#;

const UNLOCK_PAGE_HTML: &str = r#"<!DOCTYPE html>
<html lang="__LANG__">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width,initial-scale=1" />
  <title>__TITLE__</title>
  <link rel="icon" type="image/png" href="/assets/logo.png" />
  <style>
    body { font-family: system-ui, sans-serif; background: #0b1220; color: #e2e8f0; display: grid; place-items: center; min-height: 100vh; margin: 0; padding: 16px; box-sizing: border-box; }
    .card { width: 100%; max-width: 360px; padding: 24px; border: 1px solid #334155; border-radius: 14px; background: #111827; box-shadow: 0 12px 32px rgba(0,0,0,.4); }
    .brand-header { display: flex; flex-direction: column; align-items: center; text-align: center; }
    .brand-logo { width: 76px; height: auto; display: block; margin: 0 auto 12px; }
    h1 { font-size: 16px; margin: 0 0 8px; }
    p { font-size: 13px; color: #94a3b8; margin: 0 0 16px; line-height: 1.4; }
    label { display: block; font-size: 12px; color: #cbd5e1; font-weight: 600; margin-bottom: 6px; }
    .code-wrap { position: relative; }
    .code-input { width: 100%; box-sizing: border-box; padding: 10px 42px 10px 12px; border-radius: 8px; border: 1px solid #475569; background: #0f172a; color: #f8fafc; font-size: 14px; }
    .code-input.masked { -webkit-text-security: disc; text-security: disc; }
    .code-input:focus { outline: 2px solid #22c55e; outline-offset: 1px; border-color: #22c55e; }
    .toggle-vis { position: absolute; right: 6px; top: 50%; transform: translateY(-50%); width: 32px; height: 32px; padding: 0; border: 0; border-radius: 6px; background: transparent; color: #94a3b8; display: grid; place-items: center; cursor: pointer; transition: color .15s, background .15s; }
    .toggle-vis:hover { color: #f8fafc; background: rgba(148, 163, 184, 0.14); }
    .toggle-vis:focus-visible { outline: 2px solid #22c55e; outline-offset: 1px; }
    .toggle-vis svg { width: 18px; height: 18px; display: block; }
    .ttl-group { margin-top: 14px; }
    .badges { display: flex; flex-wrap: wrap; gap: 6px; }
    .badge { width: auto; margin: 0; padding: 6px 10px; border-radius: 999px; border: 1px solid #334155; background: #0f172a; color: #cbd5e1; font-size: 12px; font-weight: 600; cursor: pointer; transition: background .15s, border-color .15s, color .15s; }
    .badge:hover { border-color: #64748b; color: #f8fafc; }
    .badge.active { background: rgba(34, 197, 94, 0.16); border-color: #22c55e; color: #4ade80; }
    .custom-wrap { display: none; margin-top: 12px; padding: 14px 12px 10px; border-radius: 10px; border: 1px solid #1e293b; background: #0f172a; }
    .custom-wrap.visible { display: block; }
    .slider-stage { position: relative; padding-top: 30px; }
    .slider-bubble { position: absolute; top: 0; left: 0; transform: translateX(-50%); padding: 3px 8px; border-radius: 999px; background: #22c55e; color: #052e16; font-size: 11px; font-weight: 800; line-height: 1.25; white-space: nowrap; pointer-events: none; box-shadow: 0 4px 12px rgba(34, 197, 94, 0.35); }
    .slider-bubble::after { content: ""; position: absolute; left: 50%; top: 100%; transform: translateX(-50%); border: 5px solid transparent; border-top-color: #22c55e; }
    .range-slider { -webkit-appearance: none; appearance: none; width: 100%; height: 8px; border-radius: 999px; background: linear-gradient(to right, #22c55e 0%, #22c55e var(--pct, 25%), #1e293b var(--pct, 25%), #1e293b 100%); outline: none; cursor: pointer; margin: 6px 0; }
    .range-slider:focus-visible { box-shadow: 0 0 0 2px rgba(34, 197, 94, 0.45); }
    .range-slider::-webkit-slider-thumb { -webkit-appearance: none; appearance: none; width: 22px; height: 22px; border-radius: 50%; background: #4ade80; border: 3px solid #052e16; box-shadow: 0 0 0 2px #22c55e, 0 4px 10px rgba(0, 0, 0, .45); cursor: grab; transition: transform .12s; }
    .range-slider::-webkit-slider-thumb:active { cursor: grabbing; transform: scale(1.08); }
    .range-slider::-moz-range-thumb { width: 22px; height: 22px; border-radius: 50%; background: #4ade80; border: 3px solid #052e16; box-shadow: 0 0 0 2px #22c55e, 0 4px 10px rgba(0, 0, 0, .45); cursor: grab; box-sizing: border-box; }
    .range-slider::-moz-range-track { height: 8px; border-radius: 999px; background: transparent; }
    .slider-scale { display: flex; justify-content: space-between; font-size: 11px; color: #64748b; margin-top: 2px; }
    .code-input:disabled, .toggle-vis:disabled, .badge:disabled, .range-slider:disabled { opacity: .45; cursor: not-allowed; }
    .submit-btn { width: 100%; margin-top: 16px; padding: 10px; border-radius: 8px; border: 0; background: #22c55e; color: #052e16; font-weight: 700; font-size: 14px; cursor: pointer; transition: opacity .15s; }
    .submit-btn:disabled { opacity: .45; cursor: not-allowed; }
    .ok-banner { display: none; margin-top: 16px; padding: 12px; border-radius: 10px; background: rgba(34, 197, 94, 0.14); border: 1.5px solid #22c55e; text-align: center; color: #4ade80; }
    .ok-banner.visible { display: block; }
    .ok-banner-title { font-size: 20px; font-weight: 800; letter-spacing: 0.08em; line-height: 1.1; }
    .ok-banner-sub { font-size: 12px; color: #cbd5e1; margin-top: 4px; }
    .expired-banner { display: none; margin-top: 8px; padding: 14px 12px; border-radius: 10px; background: rgba(248, 113, 113, 0.1); border: 1px solid #ef4444; text-align: center; }
    .expired-banner.visible { display: block; }
    .expired-title { font-size: 14px; font-weight: 700; color: #f87171; }
    .expired-sub { font-size: 12.5px; color: #cbd5e1; margin-top: 6px; line-height: 1.4; }
    .msg { margin-top: 12px; font-size: 13px; min-height: 18px; }
    .err { color: #f87171; }
    .warn { color: #fbbf24; }
    .ok { color: #4ade80; }
  </style>
</head>
<body>
  <div class="card">
    <div class="brand-header">
      <img class="brand-logo" src="/assets/logo.png" alt="whatsapp-mcp-rs logo" />
      <h1>__HEADING__</h1>
      <p>__SUBTITLE__</p>
    </div>
    <div id="f" role="group" aria-label="__GROUP_ARIA__">
      <label for="code">__CODE_LABEL__</label>
      <div class="code-wrap">
        <input id="code" class="code-input masked" type="text" placeholder="__CODE_LABEL__" autocomplete="off" aria-autocomplete="none" autocapitalize="off" autocorrect="off" spellcheck="false" data-lpignore="true" data-1p-ignore="true" data-bwignore="true" data-form-type="other" autofocus />
        <button id="toggleVis" class="toggle-vis" type="button" aria-label="__SHOW_ARIA__" aria-pressed="false" title="__SHOW_TITLE__">
          <svg id="eyeOpen" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7-10-7-10-7Z"/><circle cx="12" cy="12" r="3"/></svg>
          <svg id="eyeClosed" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" style="display:none;"><path d="M17.94 17.94A10.94 10.94 0 0 1 12 19c-6.5 0-10-7-10-7a21.8 21.8 0 0 1 5.06-5.94"/><path d="M9.9 4.24A10.94 10.94 0 0 1 12 5c6.5 0 10 7 10 7a21.8 21.8 0 0 1-2.16 3.19"/><path d="M14.12 14.12a3 3 0 1 1-4.24-4.24"/><line x1="2" y1="2" x2="22" y2="22"/></svg>
        </button>
      </div>
      <div class="ttl-group">
        <label>__TTL_LABEL__</label>
        <div class="badges" role="group" aria-label="__TTL_ARIA__">
          <button type="button" class="badge active" data-minutes="6" aria-pressed="true">6 min</button>
          <button type="button" class="badge" data-minutes="7" aria-pressed="false">7 min</button>
          <button type="button" class="badge" data-minutes="8" aria-pressed="false">8 min</button>
          <button type="button" class="badge" data-minutes="9" aria-pressed="false">9 min</button>
          <button type="button" class="badge" data-custom="true" aria-pressed="false">__CUSTOM_LABEL__</button>
        </div>
        <div id="customWrap" class="custom-wrap">
          <div class="slider-stage">
            <div id="ttlBubble" class="slider-bubble" aria-live="polite">6 min</div>
            <input id="ttlMin" class="range-slider" type="range" min="3" max="15" step="1" value="6" aria-label="__SLIDER_ARIA__" />
          </div>
          <div class="slider-scale">
            <span>3 min</span>
            <span>9 min</span>
            <span>15 min</span>
          </div>
        </div>
      </div>
      <button id="btn" class="submit-btn" type="button">__SUBMIT_LABEL__</button>
    </div>
    <div id="okBanner" class="ok-banner" role="status" aria-live="polite">
      <div class="ok-banner-title">OK</div>
      <div id="okSub" class="ok-banner-sub"></div>
    </div>
    <div id="expiredBanner" class="expired-banner" role="alert">
      <div class="expired-title">__EXPIRED_TITLE__</div>
      <div class="expired-sub">__EXPIRED_SUB__</div>
    </div>
    <div id="msg" class="msg"></div>
  </div>
  <script>
    const LANG = (document.documentElement.lang || (navigator.language || "en")).toLowerCase().startsWith("es") ? "es" : "en";
    const T = LANG === "es" ? {
      showAria: "Mostrar código secreto",
      hideAria: "Ocultar código secreto",
      showTitle: "Mostrar código",
      hideTitle: "Ocultar código",
      unlockBtn: "Desbloquear",
      lockedBtn: (s) => "Bloqueado (" + s + "s)",
      lockoutMsg: (s) => "Demasiados intentos fallidos. Espera " + s + "s para volver a intentar.",
      retryReady: "Ya puedes volver a intentar.",
      enterCode: "Ingresa tu código secreto.",
      invalidRange: "Ingresa una duración entre 3 y 15 minutos.",
      verifying: "Verificando...",
      okClosing: (m) => "Desbloqueado por " + m + " min. Cerrando ventana...",
      okCloseable: (m) => "Desbloqueado por " + m + " min. Puedes cerrar esta ventana.",
      wrongOne: "Código secreto incorrecto. Te queda 1 intento.",
      wrongMany: (n) => "Código secreto incorrecto. Te quedan " + n + " intentos.",
      wrongGeneric: "Código secreto incorrecto.",
      netErr: "Error de conexión local."
    } : {
      showAria: "Show secret code",
      hideAria: "Hide secret code",
      showTitle: "Show code",
      hideTitle: "Hide code",
      unlockBtn: "Unlock",
      lockedBtn: (s) => "Locked (" + s + "s)",
      lockoutMsg: (s) => "Too many failed attempts. Wait " + s + "s before trying again.",
      retryReady: "You can try again now.",
      enterCode: "Enter your secret code.",
      invalidRange: "Duration must be between 3 and 15 minutes.",
      verifying: "Verifying...",
      okClosing: (m) => "Unlocked for " + m + " min. Closing window...",
      okCloseable: (m) => "Unlocked for " + m + " min. You can close this window.",
      wrongOne: "Incorrect secret code. 1 attempt remaining.",
      wrongMany: (n) => "Incorrect secret code. " + n + " attempts remaining.",
      wrongGeneric: "Incorrect secret code.",
      netErr: "Local connection error."
    };

    const formBox = document.getElementById("f");
    const input = document.getElementById("code");
    const toggleVis = document.getElementById("toggleVis");
    const eyeOpen = document.getElementById("eyeOpen");
    const eyeClosed = document.getElementById("eyeClosed");
    const btn = document.getElementById("btn");
    const msg = document.getElementById("msg");
    const okBanner = document.getElementById("okBanner");
    const okSub = document.getElementById("okSub");
    const expiredBanner = document.getElementById("expiredBanner");
    let unlockedDone = false;
    const supportsTextSecurity = typeof CSS !== "undefined" && CSS.supports && CSS.supports("-webkit-text-security", "disc");
    let codeVisible = false;
    let secretBuffer = "";

    function readSecretValue() {
      return supportsTextSecurity ? input.value : secretBuffer;
    }

    function clearSecretValue() {
      secretBuffer = "";
      input.value = "";
    }

    function syncInputMask() {
      if (supportsTextSecurity) {
        input.classList.toggle("masked", !codeVisible);
      } else {
        input.classList.remove("masked");
        input.value = codeVisible ? secretBuffer : "\u2022".repeat(secretBuffer.length);
      }
    }

    function setCodeVisible(visible) {
      codeVisible = Boolean(visible);
      syncInputMask();
      toggleVis.setAttribute("aria-pressed", codeVisible ? "true" : "false");
      toggleVis.setAttribute("aria-label", codeVisible ? T.hideAria : T.showAria);
      toggleVis.title = codeVisible ? T.hideTitle : T.showTitle;
      eyeOpen.style.display = codeVisible ? "none" : "block";
      eyeClosed.style.display = codeVisible ? "block" : "none";
    }

    if (!supportsTextSecurity) {
      input.addEventListener("beforeinput", (e) => {
        if (codeVisible) return;
        const start = input.selectionStart ?? secretBuffer.length;
        const end = input.selectionEnd ?? secretBuffer.length;
        if (e.inputType === "insertText" || e.inputType === "insertFromPaste") {
          const text = e.data ?? e.dataTransfer?.getData("text/plain") ?? "";
          if (e.inputType === "insertFromPaste" && !text) return;
          e.preventDefault();
          secretBuffer = secretBuffer.slice(0, start) + text + secretBuffer.slice(end);
          syncInputMask();
          const pos = start + text.length;
          input.setSelectionRange(pos, pos);
        } else if (e.inputType === "deleteContentBackward") {
          e.preventDefault();
          const delStart = start === end ? Math.max(0, start - 1) : start;
          secretBuffer = secretBuffer.slice(0, delStart) + secretBuffer.slice(end);
          syncInputMask();
          input.setSelectionRange(delStart, delStart);
        } else if (e.inputType === "deleteContentForward") {
          e.preventDefault();
          const delEnd = start === end ? Math.min(secretBuffer.length, end + 1) : end;
          secretBuffer = secretBuffer.slice(0, start) + secretBuffer.slice(delEnd);
          syncInputMask();
          input.setSelectionRange(start, start);
        }
      });
      input.addEventListener("input", () => {
        if (codeVisible) {
          secretBuffer = input.value;
        }
      });
      input.addEventListener("paste", (e) => {
        if (codeVisible) return;
        const pasted = (e.clipboardData || window.clipboardData)?.getData("text") || "";
        if (!pasted) return;
        e.preventDefault();
        const start = input.selectionStart ?? secretBuffer.length;
        const end = input.selectionEnd ?? secretBuffer.length;
        secretBuffer = secretBuffer.slice(0, start) + pasted + secretBuffer.slice(end);
        syncInputMask();
        const pos = start + pasted.length;
        input.setSelectionRange(pos, pos);
      });
    }

    input.addEventListener("copy", (e) => { if (!codeVisible) e.preventDefault(); });
    input.addEventListener("cut", (e) => { if (!codeVisible) e.preventDefault(); });

    setCodeVisible(false);
    toggleVis.addEventListener("click", () => {
      if (!supportsTextSecurity && codeVisible) {
        secretBuffer = input.value;
      }
      setCodeVisible(!codeVisible);
      input.focus();
    });
    const badges = Array.from(document.querySelectorAll(".badge"));
    const customWrap = document.getElementById("customWrap");
    const ttlMin = document.getElementById("ttlMin");
    const ttlBubble = document.getElementById("ttlBubble");
    let selectedMinutes = 6;
    let isCustom = false;
    let lockoutTimer = null;

    function setFormDisabled(disabled) {
      input.disabled = disabled;
      toggleVis.disabled = disabled;
      ttlMin.disabled = disabled;
      btn.disabled = disabled;
      badges.forEach((b) => { b.disabled = disabled; });
    }

    function showExpiredState() {
      if (unlockedDone) return;
      if (lockoutTimer) {
        clearInterval(lockoutTimer);
        lockoutTimer = null;
      }
      clearSecretValue();
      setCodeVisible(false);
      setFormDisabled(true);
      formBox.style.display = "none";
      msg.textContent = "";
      expiredBanner.classList.add("visible");
    }

    const expiryTimer = setTimeout(showExpiredState, __TOKEN_TTL_SECS__ * 1000);

    function startLockoutCountdown(seconds) {
      if (lockoutTimer) {
        clearInterval(lockoutTimer);
        lockoutTimer = null;
      }
      let remaining = Math.max(1, Math.ceil(Number(seconds) || 60));
      setFormDisabled(true);
      const renderTick = () => {
        msg.className = "msg warn";
        msg.textContent = T.lockoutMsg(remaining);
        btn.textContent = T.lockedBtn(remaining);
      };
      renderTick();
      lockoutTimer = setInterval(() => {
        remaining -= 1;
        if (remaining <= 0) {
          clearInterval(lockoutTimer);
          lockoutTimer = null;
          setFormDisabled(false);
          btn.textContent = T.unlockBtn;
          msg.className = "msg ok";
          msg.textContent = T.retryReady;
          input.focus();
        } else {
          renderTick();
        }
      }, 1000);
    }

    function syncSlider() {
      const min = Number(ttlMin.min) || 3;
      const max = Number(ttlMin.max) || 15;
      const val = Math.min(max, Math.max(min, Number(ttlMin.value) || 6));
      const ratio = (val - min) / (max - min);
      const pct = ratio * 100;
      ttlMin.style.setProperty("--pct", pct.toFixed(2) + "%");
      ttlBubble.textContent = val + " min";
      ttlBubble.style.left = "calc(" + pct.toFixed(2) + "% + " + (11 - ratio * 22).toFixed(2) + "px)";
    }

    ttlMin.addEventListener("input", syncSlider);
    syncSlider();

    badges.forEach((b) => {
      b.addEventListener("click", () => {
        badges.forEach((other) => {
          other.classList.remove("active");
          other.setAttribute("aria-pressed", "false");
        });
        b.classList.add("active");
        b.setAttribute("aria-pressed", "true");
        if (b.dataset.custom === "true") {
          isCustom = true;
          ttlMin.value = String(selectedMinutes);
          syncSlider();
          customWrap.classList.add("visible");
          ttlMin.focus();
        } else {
          isCustom = false;
          selectedMinutes = Number(b.dataset.minutes) || 6;
          customWrap.classList.remove("visible");
        }
      });
    });

    async function submitUnlock() {
      if (btn.disabled) return;
      if (!supportsTextSecurity && codeVisible) {
        secretBuffer = input.value;
      }
      const secret = readSecretValue();
      if (!secret) {
        msg.className = "msg err";
        msg.textContent = T.enterCode;
        input.focus();
        return;
      }
      const minutes = isCustom ? Number(ttlMin.value) : selectedMinutes;
      if (!Number.isInteger(minutes) || minutes < 3 || minutes > 15) {
        msg.className = "msg err";
        msg.textContent = T.invalidRange;
        if (isCustom) ttlMin.focus();
        return;
      }
      clearSecretValue();
      setCodeVisible(false);
      setFormDisabled(true);
      msg.className = "msg";
      msg.textContent = T.verifying;
      try {
        const res = await fetch(window.location.href, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ code: secret, ttl_seconds: minutes * 60 })
        });
        const data = await res.json();
        if (res.ok && data.ok) {
          unlockedDone = true;
          clearTimeout(expiryTimer);
          setFormDisabled(true);
          btn.style.display = "none";
          const mins = Math.max(3, Math.round((data.expires_in_seconds || 360) / 60));
          msg.textContent = "";
          okSub.textContent = T.okClosing(mins);
          okBanner.classList.add("visible");
          setTimeout(() => {
            window.close();
            okSub.textContent = T.okCloseable(mins);
          }, 1400);
        } else {
          const rawErr = String(data.error || "");
          if (data.expired || rawErr.toLowerCase().includes("expired unlock token")) {
            clearTimeout(expiryTimer);
            showExpiredState();
          } else if (res.status === 429) {
            startLockoutCountdown(data.retry_after_seconds || 60);
          } else {
            msg.className = "msg err";
            if (rawErr.toLowerCase().includes("invalid secret code")) {
              const rem = Number(data.remaining_attempts);
              if (Number.isInteger(rem) && rem > 0) {
                msg.textContent = rem === 1 ? T.wrongOne : T.wrongMany(rem);
              } else {
                msg.textContent = T.wrongGeneric;
              }
            } else {
              msg.textContent = rawErr || T.wrongGeneric;
            }
            setFormDisabled(false);
            input.focus();
          }
        }
      } catch (_) {
        msg.className = "msg err";
        msg.textContent = T.netErr;
        setFormDisabled(false);
      }
    }

    btn.addEventListener("click", submitUnlock);
    input.addEventListener("keydown", (e) => {
      if (e.key === "Enter") {
        e.preventDefault();
        submitUnlock();
      }
    });
  </script>
</body>
</html>"#;

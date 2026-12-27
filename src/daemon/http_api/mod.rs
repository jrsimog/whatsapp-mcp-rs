//! Modular Axum HTTP + WebSocket + Streamable MCP control plane.

mod core_routes;
mod guards;
mod lock_routes;
mod pairing_ui;
mod payloads;
mod router;

use std::sync::Arc;

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;

use crate::domain::chat_lock::ChatLockHub;
use crate::domain::pairing::PairingHub;
use crate::domain::presence::PresenceHub;
use crate::domain::security::SecurityPolicy;
use crate::domain::telemetry::AuditLogger;
use crate::error::AppError;
use crate::ports::gateway::WhatsAppGateway;
use crate::storage::sqlite::SqliteMessageStore;

pub(in crate::daemon) use guards::{
    audit_http_mutation, check_api_chat_visible, check_api_read, check_api_write,
    is_chat_visible_and_allowed, run_outbound_send, verify_bearer, verify_reply_quote_on_api,
};
pub use payloads::{
    DeletePayload, DownloadPayload, EditPayload, FetchHistoryPayload, ForwardPayload,
    MarkReadPayload, ReactPayload, RequestUnlockPayload, SendAudioPayload, SendPayload,
    SendPollPayload, StatsQuery, TokenQuery, VerifyUnlockPayload,
};
pub use router::{
    build_router, build_router_full, build_router_full_with_chat_lock, build_router_with_options,
    build_router_with_pairing,
};

#[derive(Clone)]
pub struct ApiState {
    pub gateway: Arc<dyn WhatsAppGateway>,
    pub pairing: Arc<PairingHub>,
    pub chat_lock: Arc<ChatLockHub>,
    pub presence_cooldown: Arc<PresenceHub>,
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

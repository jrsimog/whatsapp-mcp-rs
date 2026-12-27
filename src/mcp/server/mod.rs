//! Modular `rmcp` server composed from domain-scoped `ToolRouter` slices.

mod args;
pub mod discovery;
mod guards;
mod handler;
mod tools_automation;
mod tools_automation_outbox;
mod tools_chats_social;
mod tools_contacts_business;
mod tools_governance;
mod tools_groups_contacts;
mod tools_media_actions;
mod tools_messaging;
mod tools_messaging_ext;
mod tools_presence;
mod tools_read;
mod tools_read_ext;
mod tools_social_events;
mod toolsets;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use rmcp::{
    ErrorData as McpError,
    handler::server::router::tool::ToolRouter,
    model::{CallToolResult, ContentBlock, Tool},
};
use serde::Serialize;

use crate::config::ToolsetsFilter;
use crate::domain::security::{PendingSendStore, SecurityPolicy};
use crate::domain::telemetry::AuditLogger;
use crate::error::AppError;
use crate::ports::gateway::WhatsAppGateway;
use crate::storage::sqlite::SqliteMessageStore;

pub use args::*;
use toolsets::{MUTATING_TOOLS, prune_router_for_toolsets};

/// MCP Server exposing fast WAL/FTS5 WhatsApp reads, hardened security controls,
/// resource/token telemetry, and native gateway writes via `rmcp 3.12`.
#[derive(Clone)]
pub struct WhatsAppMcpServer {
    store: SqliteMessageStore,
    gateway: Arc<dyn WhatsAppGateway>,
    security: SecurityPolicy,
    pending_sends: Arc<PendingSendStore>,
    audit: Option<Arc<AuditLogger>>,
    source_label: String,
    store_dir: PathBuf,
    tool_router: ToolRouter<Self>,
    announced_update_version: Arc<Mutex<Option<String>>>,
    has_apply_update_tool: bool,
    pub(super) presence_cooldown: Arc<crate::domain::presence::PresenceHub>,
}

impl WhatsAppMcpServer {
    /// Composes all domain sub-routers into the unified MCP tool router.
    pub fn tool_router() -> ToolRouter<Self> {
        let mut router = Self::read_router();
        router.merge(Self::read_ext_router());
        router.merge(Self::messaging_router());
        router.merge(Self::messaging_ext_router());
        router.merge(Self::media_actions_router());
        router.merge(Self::chats_social_router());
        router.merge(Self::social_events_router());
        router.merge(Self::groups_contacts_router());
        router.merge(Self::contacts_business_router());
        router.merge(Self::presence_router());
        router.merge(Self::automation_router());
        router.merge(Self::automation_outbox_router());
        router.merge(Self::governance_router());
        router
    }

    pub fn new(store: SqliteMessageStore, gateway: Arc<dyn WhatsAppGateway>) -> Self {
        Self::new_with_policy(store, gateway, SecurityPolicy::default())
    }

    pub fn new_with_policy(
        store: SqliteMessageStore,
        gateway: Arc<dyn WhatsAppGateway>,
        security: SecurityPolicy,
    ) -> Self {
        let store_dir = store
            .store_dir()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("./store"));
        Self::new_with_options(
            store,
            gateway,
            security,
            ToolsetsFilter::default_enabled(),
            None,
            "mcp-stdio".to_string(),
            store_dir,
        )
    }

    pub fn new_with_options(
        store: SqliteMessageStore,
        gateway: Arc<dyn WhatsAppGateway>,
        security: SecurityPolicy,
        toolsets: ToolsetsFilter,
        audit: Option<Arc<AuditLogger>>,
        source_label: String,
        store_dir: PathBuf,
    ) -> Self {
        let mut router = Self::tool_router();
        prune_router_for_toolsets(&mut router, &toolsets);
        if !security.confirm_send {
            router.remove_route("confirm_send");
        }
        if security.read_only {
            for name in MUTATING_TOOLS {
                router.remove_route(name);
            }
        }
        let has_apply_update_tool = router.list_all().iter().any(|t| t.name == "apply_update");

        Self {
            store,
            gateway,
            security,
            pending_sends: Arc::new(PendingSendStore::new()),
            audit,
            source_label,
            store_dir,
            tool_router: router,
            announced_update_version: Arc::new(Mutex::new(None)),
            has_apply_update_tool,
            presence_cooldown: Arc::new(crate::domain::presence::PresenceHub::new()),
        }
    }

    /// Clones shared server handles while isolating per-session update-notice state.
    pub fn for_new_session(&self) -> Self {
        Self {
            store: self.store.clone(),
            gateway: self.gateway.clone(),
            security: self.security.clone(),
            pending_sends: self.pending_sends.clone(),
            audit: self.audit.clone(),
            source_label: self.source_label.clone(),
            store_dir: self.store_dir.clone(),
            tool_router: self.tool_router.clone(),
            announced_update_version: Arc::new(Mutex::new(None)),
            has_apply_update_tool: self.has_apply_update_tool,
            presence_cooldown: self.presence_cooldown.clone(),
        }
    }

    /// Returns metadata for all registered MCP tools across default full toolset.
    pub fn list_registered_tools() -> Vec<Tool> {
        Self::tool_router().list_all()
    }

    /// Returns active tools for this server instance (after `--read-only` / `--toolsets` pruning).
    pub fn active_tools(&self) -> Vec<Tool> {
        self.tool_router.list_all()
    }
}

pub(super) fn json_ok<T: Serialize>(value: &T) -> Result<CallToolResult, McpError> {
    let text = serde_json::to_string(value)
        .map_err(|e| McpError::internal_error(format!("failed serializing response: {e}"), None))?;
    Ok(CallToolResult::success(vec![ContentBlock::text(text)]))
}

pub(super) fn to_mcp_err(err: AppError) -> McpError {
    match err {
        AppError::Validation(msg) => McpError::invalid_params(msg, None),
        AppError::NotFound(msg) => McpError::invalid_params(msg, None),
        other => McpError::internal_error(other.to_string(), None),
    }
}

pub(super) fn parse_opt_iso8601(
    raw: Option<&str>,
    field: &str,
) -> Result<Option<DateTime<Utc>>, McpError> {
    let Some(val) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    DateTime::parse_from_rfc3339(val)
        .map(|dt| Some(dt.with_timezone(&Utc)))
        .map_err(|e| {
            McpError::invalid_params(
                format!("invalid ISO-8601 timestamp for '{field}' ('{val}'): {e}"),
                None,
            )
        })
}

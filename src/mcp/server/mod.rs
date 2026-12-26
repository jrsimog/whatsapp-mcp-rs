//! Modular `rmcp` server composed from domain-scoped `ToolRouter` slices.

mod args;
pub mod discovery;
mod handler;
mod tools_automation;
mod tools_chats_social;
mod tools_governance;
mod tools_groups_contacts;
mod tools_media_actions;
mod tools_messaging;
mod tools_read;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use chrono::{DateTime, Utc};
use rmcp::{
    ErrorData as McpError,
    handler::server::router::tool::ToolRouter,
    model::{CallToolResult, ContentBlock, Tool},
};
use serde::Serialize;

use crate::config::{Toolset, ToolsetsFilter};
use crate::domain::models::{
    ChatSummary, DraftConfirmation, MessageRecord, ScheduledMessageRecord,
};
use crate::domain::security::{
    PendingSendAction, PendingSendStore, SecurityPolicy, fence_untrusted_snippet,
    fence_untrusted_text, validate_reply_quote_isolation,
};
use crate::domain::telemetry::AuditLogger;
use crate::domain::updater::{StagedUpdater, format_pending_update_notice};
use crate::error::{AppError, AppResult};
use crate::ports::gateway::WhatsAppGateway;
use crate::storage::sqlite::SqliteMessageStore;

pub use args::*;

const CORE_TOOLS: &[&str] = &[
    "discover_tools",
    "get_health",
    "get_usage_stats",
    "search_contacts",
    "list_messages",
    "list_chats",
    "get_chat",
    "get_direct_chat_by_contact",
    "get_contact_chats",
    "get_last_interaction",
    "get_message_context",
    "list_groups",
    "unlock_locked_chats",
    "lock_locked_chats",
    "list_calls",
    "list_statuses",
    "get_poll_results",
    "list_unanswered_chats",
    "get_chat_analytics",
];

const MESSAGING_TOOLS: &[&str] = &[
    "send_message",
    "send_location",
    "send_contact",
    "react_message",
    "send_poll",
    "vote_poll",
    "create_event",
    "respond_event",
    "mark_read",
    "confirm_send",
];

const MEDIA_TOOLS: &[&str] = &[
    "send_file",
    "send_audio_message",
    "send_sticker",
    "download_media",
    "post_status",
    "revoke_status",
];

const ADMIN_TOOLS: &[&str] = &[
    "edit_message",
    "delete_message",
    "forward_message",
    "fetch_history",
    "export_chat",
    "reject_call",
    "archive_chat",
    "pin_chat",
    "mute_chat",
    "lock_chat",
    "star_message",
    "mark_chat_as_read",
    "delete_message_for_me",
    "clear_chat",
    "delete_chat",
    "relink_session",
    "check_update",
    "apply_update",
];

const GROUPS_TOOLS: &[&str] = &[
    "get_group_info",
    "create_group",
    "update_group_subject",
    "update_group_description",
    "manage_group_participants",
    "get_group_invite_link",
    "get_group_membership_requests",
    "leave_group",
    "update_group_settings",
    "handle_group_membership_requests",
    "join_group_by_invite",
    "list_communities",
    "manage_community",
    "create_call_link",
];

const CONTACTS_TOOLS: &[&str] = &[
    "save_contact",
    "remove_contact",
    "check_numbers",
    "list_blocked_contacts",
    "set_contact_blocked",
    "get_profile_picture",
    "update_profile",
    "list_newsletters",
    "manage_newsletter",
    "get_newsletter_messages",
];

const BUSINESS_TOOLS: &[&str] = &[
    "get_business_catalog",
    "get_business_collections",
    "get_business_order",
    "list_labels",
    "manage_label",
    "set_chat_labels",
];

const AUTOMATION_TOOLS: &[&str] = &[
    "schedule_message",
    "list_scheduled_messages",
    "cancel_scheduled_message",
    "set_outbound_kill_switch",
];

const LEAN_TOOLS: &[&str] = &[
    "discover_tools",
    "get_health",
    "list_chats",
    "list_messages",
    "get_message_context",
    "search_contacts",
    "send_message",
    "react_message",
    "mark_read",
    "download_media",
    "send_file",
    "send_audio_message",
    "unlock_locked_chats",
    "lock_locked_chats",
];

const MUTATING_TOOLS: &[&str] = &[
    "send_message",
    "send_location",
    "send_contact",
    "send_file",
    "send_audio_message",
    "send_sticker",
    "react_message",
    "edit_message",
    "delete_message",
    "forward_message",
    "mark_read",
    "reject_call",
    "send_poll",
    "vote_poll",
    "create_event",
    "respond_event",
    "post_status",
    "revoke_status",
    "archive_chat",
    "pin_chat",
    "mute_chat",
    "lock_chat",
    "star_message",
    "mark_chat_as_read",
    "delete_message_for_me",
    "clear_chat",
    "delete_chat",
    "create_group",
    "update_group_subject",
    "update_group_description",
    "manage_group_participants",
    "leave_group",
    "update_group_settings",
    "handle_group_membership_requests",
    "join_group_by_invite",
    "manage_community",
    "create_call_link",
    "save_contact",
    "remove_contact",
    "set_contact_blocked",
    "update_profile",
    "manage_newsletter",
    "manage_label",
    "set_chat_labels",
    "schedule_message",
    "cancel_scheduled_message",
    "set_outbound_kill_switch",
    "confirm_send",
    "relink_session",
    "apply_update",
];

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
}

impl WhatsAppMcpServer {
    /// Composes all domain sub-routers into the unified MCP tool router.
    pub fn tool_router() -> ToolRouter<Self> {
        let mut router = Self::read_router();
        router.merge(Self::messaging_router());
        router.merge(Self::media_actions_router());
        router.merge(Self::chats_social_router());
        router.merge(Self::groups_contacts_router());
        router.merge(Self::automation_router());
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
        Self::new_with_options(
            store,
            gateway,
            security,
            ToolsetsFilter::default_enabled(),
            None,
            "mcp-stdio".to_string(),
            PathBuf::from("./store"),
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

        if toolsets.is_lean() {
            let keep: std::collections::HashSet<&str> = LEAN_TOOLS.iter().copied().collect();
            let all_names: Vec<String> = router
                .list_all()
                .into_iter()
                .map(|t| t.name.to_string())
                .collect();
            for name in all_names {
                if !keep.contains(name.as_str()) {
                    router.remove_route(&name);
                }
            }
        } else {
            if !toolsets.includes(Toolset::Core) {
                for name in CORE_TOOLS {
                    router.remove_route(name);
                }
            }
            if !toolsets.includes(Toolset::Messaging) {
                for name in MESSAGING_TOOLS {
                    router.remove_route(name);
                }
            }
            if !toolsets.includes(Toolset::Media) {
                for name in MEDIA_TOOLS {
                    router.remove_route(name);
                }
            }
            if !toolsets.includes(Toolset::Admin) {
                for name in ADMIN_TOOLS {
                    router.remove_route(name);
                }
            }
            if !toolsets.includes(Toolset::Groups) {
                for name in GROUPS_TOOLS {
                    router.remove_route(name);
                }
            }
            if !toolsets.includes(Toolset::Contacts) {
                for name in CONTACTS_TOOLS {
                    router.remove_route(name);
                }
            }
            if !toolsets.includes(Toolset::Business) {
                for name in BUSINESS_TOOLS {
                    router.remove_route(name);
                }
            }
            if !toolsets.includes(Toolset::Automation) {
                for name in AUTOMATION_TOOLS {
                    router.remove_route(name);
                }
            }
        }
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

    pub(super) fn check_chat_read(&self, raw_jid: &str) -> Result<(), McpError> {
        let candidates = self.store.resolve_jid_equivalents(raw_jid);
        self.security
            .check_chat_read_candidates(raw_jid, &candidates)
            .map_err(to_mcp_err)
    }

    pub(super) fn check_write(&self, target: &str) -> Result<(), McpError> {
        let candidates = self.store.resolve_jid_equivalents(target);
        self.security
            .check_write_candidates(Some(target), &candidates)
            .map_err(to_mcp_err)
    }

    pub(super) fn check_outbox_cancel(&self, target: &str) -> Result<(), McpError> {
        let candidates = self.store.resolve_jid_equivalents(target);
        self.security
            .check_outbox_cancel_candidates(target, &candidates)
            .map_err(to_mcp_err)
    }

    pub(super) fn is_chat_allowed_resolved(&self, raw_jid: &str) -> bool {
        let candidates = self.store.resolve_jid_equivalents(raw_jid);
        self.security.is_any_chat_allowed(&candidates)
    }

    /// Validates that any `reply_to_message_id` belongs to `target` (or its `LID <-> PN` alias)
    /// and never references a locked conversation while the locker is closed.
    pub(super) async fn check_reply_quote(
        &self,
        target: &str,
        reply_to_message_id: Option<&str>,
    ) -> Result<(), McpError> {
        let Some(quoted_id) = reply_to_message_id.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(());
        };
        let (quoted_chats, any_locked) = self
            .store
            .find_quoted_message_chats(quoted_id)
            .map_err(to_mcp_err)?;
        if any_locked && !self.locked_chats_unlocked().await {
            return Err(to_mcp_err(AppError::Validation(format!(
                "cross_chat_quote_blocked: quoted message '{quoted_id}' is not accessible"
            ))));
        }
        let target_candidates = self.store.resolve_jid_equivalents(target);
        validate_reply_quote_isolation(quoted_id, &quoted_chats, &target_candidates)
            .map_err(to_mcp_err)
    }

    /// Stages a `--confirm-send` draft enriched with the resolved contact or group display name.
    pub(super) async fn stage_draft(
        &self,
        action_label: &str,
        norm_recipient: &str,
        preview: &str,
        action: PendingSendAction,
    ) -> DraftConfirmation {
        let include_locked = self.locked_chats_unlocked().await;
        let name = self
            .store
            .resolve_display_name(norm_recipient, include_locked)
            .map(|n| {
                if self.security.scrub_inbound {
                    self.sanitize_untrusted("recipient_name", &n)
                } else {
                    n
                }
            });
        self.pending_sends
            .stage_with_name(action_label, norm_recipient, name, preview, action)
    }

    /// Reserves an RAII outbound send slot, applies optional human-pacing jitter, commits on
    /// success, refunds on validation error, and records gateway failures toward the circuit breaker.
    pub(super) async fn dispatch_outbound<T>(
        &self,
        fut: impl std::future::Future<Output = AppResult<T>>,
    ) -> Result<T, McpError> {
        let permit = self.security.reserve_outbound_send().map_err(to_mcp_err)?;
        if let Some(jitter) = self.security.compute_send_jitter() {
            tokio::time::sleep(jitter).await;
        }
        match fut.await {
            Ok(out) => {
                permit.mark_succeeded();
                Ok(out)
            }
            Err(err) => {
                if matches!(err, AppError::Gateway(_) | AppError::Protocol(_)) {
                    permit.mark_gateway_failure();
                }
                Err(to_mcp_err(err))
            }
        }
    }

    /// Returns a pending-update notice once per staged version for non-updater tools.
    pub(super) fn pending_update_notice_for_tool(&self, tool: &str) -> Option<String> {
        if matches!(tool, "get_health" | "check_update" | "apply_update") {
            return None;
        }
        let upd = StagedUpdater::read_status_from_disk(&self.store_dir)
            .filter(|status| status.restart_pending);
        let Some(upd) = upd else {
            let mut guard = match self.announced_update_version.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            *guard = None;
            return None;
        };
        let ver = upd.available_version.as_deref()?;
        let mut guard = match self.announced_update_version.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if guard.as_deref() == Some(ver) {
            return None;
        }
        *guard = Some(ver.to_string());
        Some(format_pending_update_notice(
            &upd.current_version,
            ver,
            self.has_apply_update_tool,
        ))
    }

    pub(super) fn record_outcome(
        &self,
        tool: &str,
        start: Instant,
        target: Option<&str>,
        is_mutating: bool,
        mut res: Result<CallToolResult, McpError>,
    ) -> Result<CallToolResult, McpError> {
        let latency_ms = start.elapsed().as_secs_f64() * 1000.0;
        let (ok, bytes, outcome_label, err_detail) = match &res {
            Ok(call_res) => {
                let b: usize = call_res
                    .content
                    .iter()
                    .filter_map(|c| c.as_text().map(|t| t.text.len()))
                    .sum();
                let staged = is_mutating
                    && call_res.content.iter().any(|c| {
                        c.as_text()
                            .is_some_and(|t| t.text.contains("\"confirmation_required\""))
                    });
                (
                    true,
                    b,
                    if staged { "staged" } else { "ok" },
                    None::<String>,
                )
            }
            Err(e) => (false, 0, "error", Some(e.message.to_string())),
        };

        let _ = self
            .store
            .record_tool_usage(&self.source_label, tool, latency_ms, bytes, ok);

        if is_mutating && let Some(ref audit) = self.audit {
            let _ = audit.log(
                &self.source_label,
                tool,
                target,
                outcome_label,
                latency_ms,
                err_detail.as_deref(),
            );
        }

        if let Ok(ref mut call_res) = res
            && let Some(notice) = self.pending_update_notice_for_tool(tool)
        {
            call_res.content.push(ContentBlock::text(notice));
        }

        res
    }

    pub(super) fn sanitize_untrusted(&self, source_kind: &str, text: &str) -> String {
        fence_untrusted_text(source_kind, text, self.security.fence_mode)
    }

    pub(super) fn scrub_message(&self, msg: MessageRecord) -> MessageRecord {
        self.scrub_message_with_snippet(msg, None, None)
    }

    pub(super) fn scrub_message_with_snippet(
        &self,
        mut msg: MessageRecord,
        snippet_query: Option<&str>,
        max_chars: Option<usize>,
    ) -> MessageRecord {
        if self.security.scrub_inbound {
            msg.content = fence_untrusted_snippet(
                "message",
                &msg.content,
                snippet_query,
                max_chars,
                self.security.fence_mode,
            );
            msg.filename = msg
                .filename
                .map(|s| self.sanitize_untrusted("filename", &s));
            msg.sender_name = msg
                .sender_name
                .map(|s| self.sanitize_untrusted("sender_name", &s));
            msg.chat_name = msg
                .chat_name
                .map(|s| self.sanitize_untrusted("chat_name", &s));
        } else if let Some(cap) = max_chars {
            msg.content = crate::storage::sqlite::search::truncate_content_around_query(
                &msg.content,
                snippet_query,
                cap,
            );
        }
        msg
    }

    pub(super) async fn locked_chats_unlocked(&self) -> bool {
        self.gateway
            .locked_chats_status()
            .await
            .map(|s| s.unlocked)
            .unwrap_or(false)
    }

    pub(super) fn ensure_chat_visible(
        &self,
        chat_jid: &str,
        include_locked: bool,
    ) -> Result<(), McpError> {
        if !include_locked && self.store.is_chat_locked(chat_jid).unwrap_or(false) {
            return Err(to_mcp_err(AppError::NotFound(format!(
                "chat '{chat_jid}' not found"
            ))));
        }
        Ok(())
    }

    pub(super) async fn check_chat_visible(&self, chat_jid: &str) -> Result<(), McpError> {
        let include_locked = self.locked_chats_unlocked().await;
        self.ensure_chat_visible(chat_jid, include_locked)
    }

    pub(super) async fn check_status_write_recipients(
        &self,
        recipients: &[String],
    ) -> Result<(), McpError> {
        self.security
            .check_write_allowed(None)
            .map_err(to_mcp_err)?;
        let restricted =
            self.security.allowed_recipients.is_some() || self.security.allowed_chats.is_some();
        if restricted {
            if recipients.is_empty() {
                return Err(to_mcp_err(AppError::Validation(
                    "status broadcast to all contacts is blocked when --allow-recipients or --allow-chats is configured; specify explicit allowed recipients".to_string(),
                )));
            }
            let include_locked = self.locked_chats_unlocked().await;
            for recipient in recipients {
                self.check_write(recipient)?;
                self.ensure_chat_visible(recipient, include_locked)?;
            }
        }
        Ok(())
    }

    pub(super) fn scrub_chat(&self, mut chat: ChatSummary) -> ChatSummary {
        if self.security.scrub_inbound {
            chat.name = chat.name.map(|s| self.sanitize_untrusted("chat_name", &s));
            chat.last_message = chat
                .last_message
                .map(|s| self.sanitize_untrusted("chat_preview", &s));
        }
        chat
    }

    pub(super) fn scrub_scheduled_record(
        &self,
        mut rec: ScheduledMessageRecord,
    ) -> ScheduledMessageRecord {
        if self.security.scrub_inbound {
            rec.recipient_name = rec
                .recipient_name
                .map(|s| self.sanitize_untrusted("recipient_name", &s));
        }
        rec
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

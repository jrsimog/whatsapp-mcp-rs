//! Security, lock-visibility, anti-injection scrubbing, and audit helpers for `WhatsAppMcpServer`.

use std::future::Future;
use std::time::Instant;

use rmcp::{
    ErrorData as McpError,
    model::{CallToolResult, ContentBlock},
};
use serde_json::Value;

use super::{WhatsAppMcpServer, to_mcp_err};
use crate::domain::models::{
    ChatSummary, DraftConfirmation, MessageRecord, ScheduledMessageRecord,
};
use crate::domain::security::{
    PendingSendAction, fence_untrusted_snippet, fence_untrusted_text,
    validate_reply_quote_isolation,
};
use crate::domain::text::truncate_content_around_query;
use crate::domain::updater::{StagedUpdater, format_pending_update_notice};
use crate::error::{AppError, AppResult};

enum OutboundRecheck<'a> {
    Targets(&'a [&'a str]),
    Quote(&'a str, Option<&'a str>),
    Forward(&'a str, &'a str),
}

impl WhatsAppMcpServer {
    pub(super) fn reject_if_read_only(&self) -> Result<(), McpError> {
        if self.security.read_only {
            return Err(McpError::invalid_params(
                "operation rejected: whatsapp-mcp-rs is running in read-only mode",
                None,
            ));
        }
        Ok(())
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
    /// without revealing whether a blocked quote belongs to a locked conversation.
    pub(super) async fn check_reply_quote(
        &self,
        target: &str,
        reply_to_message_id: Option<&str>,
    ) -> Result<(), McpError> {
        let Some(quoted_id) = reply_to_message_id.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(());
        };
        let (quoted_chats, _any_locked) = self
            .store
            .find_quoted_message_chats(quoted_id)
            .map_err(to_mcp_err)?;
        let include_locked = self.locked_chats_unlocked().await;
        let visible_chats: Vec<String> = quoted_chats
            .into_iter()
            .filter(|c| {
                (include_locked || !self.store.is_chat_locked(c).unwrap_or(true))
                    && (self.security.allowed_chats.is_none() || self.is_chat_allowed_resolved(c))
            })
            .collect();
        let target_candidates = self.store.resolve_jid_equivalents(target);
        validate_reply_quote_isolation(quoted_id, &visible_chats, &target_candidates)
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

    /// Reserves an outbound send slot and re-checks kill-switch and target policy after jitter.
    pub(super) async fn dispatch_outbound<T>(
        &self,
        target: &str,
        fut: impl Future<Output = AppResult<T>>,
    ) -> Result<T, McpError> {
        self.dispatch_outbound_targets(&[target], fut).await
    }

    /// Reserves an outbound send slot and re-checks kill-switch and all targets after jitter.
    pub(super) async fn dispatch_outbound_targets<T>(
        &self,
        targets: &[&str],
        fut: impl Future<Output = AppResult<T>>,
    ) -> Result<T, McpError> {
        self.dispatch_outbound_guarded(OutboundRecheck::Targets(targets), fut)
            .await
    }

    /// Re-checks kill-switch, target policy, and `reply_to_message_id` isolation after jitter.
    pub(super) async fn dispatch_outbound_with_quote<T>(
        &self,
        target: &str,
        reply_to: Option<&str>,
        fut: impl Future<Output = AppResult<T>>,
    ) -> Result<T, McpError> {
        self.dispatch_outbound_guarded(OutboundRecheck::Quote(target, reply_to), fut)
            .await
    }

    /// Re-checks kill-switch, source read visibility, and target write visibility after jitter.
    pub(super) async fn dispatch_outbound_forward<T>(
        &self,
        source: &str,
        target: &str,
        fut: impl Future<Output = AppResult<T>>,
    ) -> Result<T, McpError> {
        self.dispatch_outbound_guarded(OutboundRecheck::Forward(source, target), fut)
            .await
    }

    async fn dispatch_outbound_guarded<T>(
        &self,
        recheck: OutboundRecheck<'_>,
        fut: impl Future<Output = AppResult<T>>,
    ) -> Result<T, McpError> {
        let permit = self.security.reserve_outbound_send().map_err(to_mcp_err)?;
        if let Some(jitter) = self.security.compute_send_jitter() {
            tokio::time::sleep(jitter).await;
            if self.security.is_kill_switch_enabled() {
                return Err(to_mcp_err(AppError::Validation(
                    "outbound kill-switch is active: all outbound WhatsApp mutations are paused"
                        .to_string(),
                )));
            }
            self.recheck_outbound_policy(recheck).await?;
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

    async fn recheck_outbound_policy(&self, recheck: OutboundRecheck<'_>) -> Result<(), McpError> {
        match recheck {
            OutboundRecheck::Targets(targets) => {
                let mut saw_target = false;
                for t in targets
                    .iter()
                    .copied()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    saw_target = true;
                    self.check_write(t)?;
                    self.check_chat_visible(t).await?;
                }
                if !saw_target {
                    self.security
                        .check_write_allowed(None)
                        .map_err(to_mcp_err)?;
                }
            }
            OutboundRecheck::Quote(target, reply_to) => {
                self.check_write(target)?;
                self.check_chat_visible(target).await?;
                self.check_reply_quote(target, reply_to).await?;
            }
            OutboundRecheck::Forward(source, target) => {
                self.check_chat_read(source)?;
                self.check_chat_visible(source).await?;
                self.check_write(target)?;
                self.check_chat_visible(target).await?;
            }
        }
        Ok(())
    }

    /// Returns a pending-update notice once per staged version for non-updater tools.
    pub(super) fn pending_update_notice_for_tool(&self, tool: &str) -> Option<String> {
        if matches!(tool, "get_health" | "check_update" | "apply_update") {
            return None;
        }
        let upd =
            StagedUpdater::read_status_from_disk(&self.store_dir).filter(|s| s.restart_pending);
        let mut guard = self
            .announced_update_version
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(upd) = upd else {
            *guard = None;
            return None;
        };
        let ver = upd.available_version.as_deref()?;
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
        let (ok, bytes, label, err_detail) = match &res {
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
        drop(
            self.store
                .record_tool_usage(&self.source_label, tool, latency_ms, bytes, ok),
        );
        if is_mutating && let Some(ref audit) = self.audit {
            drop(audit.log(
                &self.source_label,
                tool,
                target,
                label,
                latency_ms,
                err_detail.as_deref(),
            ));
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

    pub(super) fn sanitize_json_strings(&self, source_kind: &str, value: &mut serde_json::Value) {
        if !self.security.scrub_inbound {
            return;
        }
        sanitize_json_value(source_kind, value, self.security.fence_mode);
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
            msg.content = truncate_content_around_query(&msg.content, snippet_query, cap);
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
        if !include_locked && self.store.is_chat_locked(chat_jid).unwrap_or(true) {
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

fn sanitize_json_value(
    source_kind: &str,
    value: &mut Value,
    mode: crate::domain::security::UntrustedFenceMode,
) {
    match value {
        Value::String(s) => *s = fence_untrusted_text(source_kind, s, mode),
        Value::Array(items) => {
            items
                .iter_mut()
                .for_each(|i| sanitize_json_value(source_kind, i, mode));
        }
        Value::Object(map) => {
            const SAFE: &str = "id,order_id,product_id,collection_id,jid,currency,url,image_url,link,token,availability,status,cursor,after";
            for (k, v) in map.iter_mut() {
                if !SAFE.split(',').any(|sk| sk == k) {
                    sanitize_json_value(source_kind, v, mode);
                }
            }
        }
        _ => {}
    }
}

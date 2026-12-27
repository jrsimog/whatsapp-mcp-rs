//! Resource reading, completion, and subscription polling helpers for `ServerHandler`.

use std::time::Duration;

use rmcp::{
    ErrorData as McpError,
    model::{
        CompleteRequestParams, Resource, ResourceTemplate, ResourceUpdatedNotification,
        ResourceUpdatedNotificationParam, ServerNotification, SubscriptionFilter,
    },
    service::SubscriptionContext,
};

use super::super::{WhatsAppMcpServer, to_mcp_err};
use crate::domain::models::{ChatListQuery, ChatSummary, MessageQuery};

pub(super) fn decode_percent_uri_segment(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'%'
            && idx + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                (bytes[idx + 1] as char).to_digit(16),
                (bytes[idx + 2] as char).to_digit(16),
            )
        {
            out.push(((hi << 4) | lo) as u8);
            idx += 3;
            continue;
        }
        out.push(bytes[idx]);
        idx += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(super) fn static_resources() -> Vec<Resource> {
    vec![
        Resource::new("whatsapp://health", "health")
            .with_title("WhatsApp Connection Health")
            .with_description(
                "Live protocol connection status, version, outbound safety, and SQLite counts.",
            )
            .with_mime_type("application/json"),
        Resource::new("whatsapp://chats/recent", "recent_chats")
            .with_title("Recent WhatsApp Chats")
            .with_description(
                "Top 20 recent visible chats (excludes locked chats unless unlocked).",
            )
            .with_mime_type("application/json"),
        Resource::new("whatsapp://chats/unread", "unread_chats")
            .with_title("Unread WhatsApp Chats")
            .with_description("Visible chats with unread messages or marked as unread.")
            .with_mime_type("application/json"),
        Resource::new("whatsapp://outbox/scheduled", "scheduled_outbox")
            .with_title("Scheduled WhatsApp Outbox")
            .with_description("Pending and recent scheduled outbound messages persisted in SQLite.")
            .with_mime_type("application/json"),
    ]
}

pub(super) fn resource_templates() -> Vec<ResourceTemplate> {
    vec![
        ResourceTemplate::new("whatsapp://chat/{jid}/messages", "chat_messages")
            .with_title("WhatsApp Chat Messages")
            .with_description("Recent fenced messages for a specific visible WhatsApp chat JID.")
            .with_mime_type("application/json"),
        ResourceTemplate::new("whatsapp://chat/{jid}/analytics", "chat_analytics")
            .with_title("WhatsApp Chat Analytics")
            .with_description(
                "Local SQLite message volume, reply latency, peak hours, and media breakdown for a chat JID.",
            )
            .with_mime_type("application/json"),
    ]
}

pub(super) fn accepted_filter(requested: &SubscriptionFilter) -> Option<SubscriptionFilter> {
    const KNOWN_URIS: &[&str] = &[
        "whatsapp://health",
        "whatsapp://chats/recent",
        "whatsapp://chats/unread",
        "whatsapp://outbox/scheduled",
    ];
    let accepted_uris: Vec<String> = requested
        .resource_subscriptions
        .as_ref()
        .map(|uris| {
            uris.iter()
                .filter(|u| KNOWN_URIS.contains(&u.as_str()))
                .cloned()
                .collect()
        })
        .unwrap_or_default();

    if accepted_uris.is_empty() {
        return None;
    }
    let mut filter = SubscriptionFilter::new();
    filter.resource_subscriptions = Some(accepted_uris);
    Some(filter)
}

impl WhatsAppMcpServer {
    pub(super) async fn read_resource_json(&self, uri: &str) -> Result<String, McpError> {
        match uri {
            "whatsapp://health" => self.read_health_resource().await,
            "whatsapp://chats/recent" => self.read_chats_resource(20, false).await,
            "whatsapp://chats/unread" => self.read_chats_resource(50, true).await,
            "whatsapp://outbox/scheduled" => self.read_outbox_resource().await,
            other => self.read_chat_resource_json(other).await,
        }
    }

    async fn read_health_resource(&self) -> Result<String, McpError> {
        let mut health = self.gateway.health().await.map_err(to_mcp_err)?;
        if health.outbound_safety.is_none() {
            health.outbound_safety = Some(self.security.outbound_safety_status());
        }
        serde_json::to_string_pretty(&health)
            .map_err(|e| McpError::internal_error(format!("failed serializing health: {e}"), None))
    }

    async fn read_chats_resource(
        &self,
        limit: usize,
        unread_only: bool,
    ) -> Result<String, McpError> {
        let include_locked = self.locked_chats_unlocked().await;
        let chats: Vec<ChatSummary> = self
            .store
            .list_chats_query(&ChatListQuery {
                limit,
                include_last_message: true,
                unread_only,
                include_locked,
                allowed_chats: self.security.allowed_chats.clone(),
                ..Default::default()
            })
            .map_err(to_mcp_err)?
            .into_iter()
            .map(|c| self.scrub_chat(c))
            .collect();
        serde_json::to_string_pretty(&chats)
            .map_err(|e| McpError::internal_error(format!("failed serializing chats: {e}"), None))
    }

    async fn read_outbox_resource(&self) -> Result<String, McpError> {
        let rows = self.list_visible_scheduled_messages(None, 50).await?;
        let clean: Vec<_> = rows
            .into_iter()
            .map(|r| self.scrub_scheduled_record(r))
            .collect();
        serde_json::to_string_pretty(&clean)
            .map_err(|e| McpError::internal_error(format!("failed serializing outbox: {e}"), None))
    }

    async fn read_chat_resource_json(&self, uri: &str) -> Result<String, McpError> {
        let Some(rest) = uri.strip_prefix("whatsapp://chat/") else {
            return Err(McpError::resource_not_found(
                format!("unknown WhatsApp resource URI: {uri}"),
                None,
            ));
        };
        if let Some(encoded_jid) = rest
            .strip_suffix("/messages")
            .filter(|s| !s.trim().is_empty())
        {
            let decoded_jid = decode_percent_uri_segment(encoded_jid);
            let include_locked = self.locked_chats_unlocked().await;
            self.check_chat_read(&decoded_jid)?;
            self.ensure_chat_visible(&decoded_jid, include_locked)?;
            let msgs: Vec<_> = self
                .store
                .list_messages(&MessageQuery {
                    chat_jid: Some(decoded_jid),
                    allowed_chats: self.security.allowed_chats.clone(),
                    include_locked,
                    limit: 30,
                    page: 0,
                    ..Default::default()
                })
                .map_err(to_mcp_err)?
                .into_iter()
                .map(|m| self.scrub_message(m))
                .collect();
            return serde_json::to_string_pretty(&msgs).map_err(|e| {
                McpError::internal_error(format!("failed serializing chat messages: {e}"), None)
            });
        }
        if let Some(encoded_jid) = rest
            .strip_suffix("/analytics")
            .filter(|s| !s.trim().is_empty())
        {
            let decoded_jid = decode_percent_uri_segment(encoded_jid);
            let include_locked = self.locked_chats_unlocked().await;
            self.check_chat_read(&decoded_jid)?;
            let mut analytics = self
                .store
                .get_chat_analytics(&decoded_jid, None, include_locked)
                .map_err(to_mcp_err)?;
            if self.security.scrub_inbound {
                analytics.chat_name = analytics
                    .chat_name
                    .take()
                    .map(|n| self.sanitize_untrusted("chat_name", &n));
                for p in &mut analytics.top_participants {
                    p.sender_name = p
                        .sender_name
                        .take()
                        .map(|n| self.sanitize_untrusted("sender_name", &n));
                }
            }
            return serde_json::to_string_pretty(&analytics).map_err(|e| {
                McpError::internal_error(format!("failed serializing chat analytics: {e}"), None)
            });
        }
        Err(McpError::resource_not_found(
            format!("unknown WhatsApp resource URI: {uri}"),
            None,
        ))
    }

    pub(super) async fn complete_argument(&self, request: &CompleteRequestParams) -> Vec<String> {
        let arg_name = request.argument.name.as_str();
        let prefix = request.argument.value.trim().to_ascii_lowercase();
        match arg_name {
            "jid" | "chat_jid" | "group_jid" => {
                let groups_only = arg_name == "group_jid";
                let include_locked = self.locked_chats_unlocked().await;
                let chats = self
                    .store
                    .list_chats_query(&ChatListQuery {
                        query: (!prefix.is_empty()).then(|| prefix.clone()),
                        limit: 25,
                        include_last_message: false,
                        include_locked,
                        allowed_chats: self.security.allowed_chats.clone(),
                        ..Default::default()
                    })
                    .unwrap_or_default();
                chats
                    .into_iter()
                    .filter(|c| !groups_only || c.is_group)
                    .map(|c| c.jid)
                    .take(25)
                    .collect()
            }
            "tone" => [
                "concise",
                "friendly",
                "formal",
                "casual",
                "professional",
                "empathetic",
                "direct",
            ]
            .into_iter()
            .filter(|t| prefix.is_empty() || t.starts_with(&prefix))
            .map(str::to_string)
            .collect(),
            _ => Vec::new(),
        }
    }

    pub(super) async fn listen_subscriptions(&self, context: SubscriptionContext) {
        let subscribed: Vec<String> = context
            .accepted()
            .resource_subscriptions
            .clone()
            .unwrap_or_default();
        if subscribed.is_empty() {
            context.cancelled().await;
            return;
        }
        let watch_chats = subscribed
            .iter()
            .any(|u| u == "whatsapp://chats/recent" || u == "whatsapp://chats/unread");
        let watch_health = subscribed.iter().any(|u| u == "whatsapp://health");
        let watch_outbox = subscribed
            .iter()
            .any(|u| u == "whatsapp://outbox/scheduled");

        let mut last_store_sig = if watch_chats {
            self.visible_chats_signature().await
        } else {
            None
        };
        let mut last_status = if watch_health {
            self.gateway.health().await.ok().map(|h| h.protocol.status)
        } else {
            None
        };
        let mut last_outbox_sig = if watch_outbox {
            self.visible_outbox_signature().await
        } else {
            None
        };

        let mut interval = tokio::time::interval(Duration::from_millis(1500));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                _ = context.cancelled() => break,
                _ = interval.tick() => {
                    let keep_going = self.poll_subscription_tick(
                        &context,
                        &subscribed,
                        (watch_chats, watch_health, watch_outbox),
                        &mut last_store_sig,
                        &mut last_status,
                        &mut last_outbox_sig,
                    ).await;
                    if !keep_going {
                        break;
                    }
                }
            }
        }
    }

    async fn poll_subscription_tick(
        &self,
        context: &SubscriptionContext,
        subscribed: &[String],
        flags: (bool, bool, bool),
        last_store_sig: &mut Option<Vec<super::VisibleChatSigEntry>>,
        last_status: &mut Option<crate::domain::protocol::ConnectionStatus>,
        last_outbox_sig: &mut Option<Vec<(String, String, u32)>>,
    ) -> bool {
        let (watch_chats, watch_health, watch_outbox) = flags;
        if watch_chats {
            let current_sig = self.visible_chats_signature().await;
            if current_sig != *last_store_sig {
                *last_store_sig = current_sig;
                for uri in subscribed {
                    if (uri == "whatsapp://chats/recent" || uri == "whatsapp://chats/unread")
                        && !send_resource_updated(context, uri).await
                    {
                        return false;
                    }
                }
            }
        }
        if watch_health {
            let current_status = self.gateway.health().await.ok().map(|h| h.protocol.status);
            if current_status != *last_status {
                *last_status = current_status;
                if !send_resource_updated(context, "whatsapp://health").await {
                    return false;
                }
            }
        }
        if watch_outbox {
            let current_outbox = self.visible_outbox_signature().await;
            if current_outbox != *last_outbox_sig {
                *last_outbox_sig = current_outbox;
                if !send_resource_updated(context, "whatsapp://outbox/scheduled").await {
                    return false;
                }
            }
        }
        true
    }
}

async fn send_resource_updated(context: &SubscriptionContext, uri: &str) -> bool {
    let notif = ServerNotification::ResourceUpdatedNotification(ResourceUpdatedNotification::new(
        ResourceUpdatedNotificationParam::new(uri.to_string()),
    ));
    context.sink().send(notif).await.is_ok()
}

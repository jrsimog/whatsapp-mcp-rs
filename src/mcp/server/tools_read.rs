//! Core read, discovery, telemetry, and FTS5 search MCP tools.

use std::collections::HashMap;
use std::time::Instant;

use rmcp::{
    ErrorData as McpError, handler::server::wrapper::Parameters, model::CallToolResult, tool,
    tool_router,
};

use super::args::{
    DiscoverToolsArgs, GetChatArgs, GetContactChatsArgs, GetDirectChatByContactArgs, ListChatsArgs,
    ListMessagesArgs, ListMessagesItem, SearchContactsArgs, UsageStatsArgs,
};
use super::discovery::discover_matching_tools;
use super::{WhatsAppMcpServer, json_ok, parse_opt_iso8601, to_mcp_err};
use crate::domain::models::{
    ChatListQuery, ChatSortBy, ChatSummary, MessageContext, MessageQuery, MessageRecord,
    MessageSortBy,
};
use crate::storage::sqlite::search::looks_like_jid_or_phone;

const MAX_CONTEXT_EXPANSIONS: usize = 50;

#[tool_router(router = read_router, vis = "pub(super)")]
impl WhatsAppMcpServer {
    #[tool(
        description = "Discover the best WhatsApp MCP tool(s) across the full 88-tool catalog by natural-language intent (English or Spanish), including disabled toolset hints.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn discover_tools(
        &self,
        Parameters(args): Parameters<DiscoverToolsArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let active_names: std::collections::HashSet<String> = self
            .active_tools()
            .into_iter()
            .map(|t| t.name.to_string())
            .collect();
        let response = discover_matching_tools(
            &args.query,
            args.toolset.as_deref(),
            &active_names,
            args.include_disabled.unwrap_or(true),
            args.limit.unwrap_or(8),
        );
        let res = json_ok(&response);
        self.record_outcome("discover_tools", start, None, false, res)
    }

    #[tool(
        description = "Get protocol connection health, version source, reconnection stats, and SQLite index counts.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn get_health(&self) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let res = async {
            let mut health = self.gateway.health().await.map_err(to_mcp_err)?;
            if health.outbound_safety.is_none() {
                health.outbound_safety = Some(self.security.outbound_safety_status());
            }
            json_ok(&health)
        }
        .await;
        self.record_outcome("get_health", start, None, false, res)
    }

    #[tool(
        description = "Get live RAM/CPU/disk usage, SQLite index counts, and per-tool latency/token consumption metrics.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn get_usage_stats(
        &self,
        Parameters(args): Parameters<UsageStatsArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let window_hours = args.window_hours.unwrap_or(24);
        let res = async {
            let stats = match self.gateway.usage_stats(window_hours).await {
                Ok(s) => s,
                Err(_) => self
                    .store
                    .usage_stats(window_hours, &self.store_dir)
                    .map_err(to_mcp_err)?,
            };
            json_ok(&stats)
        }
        .await;
        self.record_outcome("get_usage_stats", start, None, false, res)
    }

    #[tool(
        description = "Search WhatsApp contacts by name or phone number (including LID-resolved names).",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn search_contacts(
        &self,
        Parameters(args): Parameters<SearchContactsArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let include_locked = self.locked_chats_unlocked().await;
        let res = (|| {
            let mut contacts = self
                .store
                .search_contacts_fuzzy(&args.query, include_locked)
                .map_err(to_mcp_err)?;
            if self.security.allowed_chats.is_some() {
                contacts.retain(|c| self.is_chat_allowed_resolved(&c.jid));
            }
            if self.security.scrub_inbound {
                for c in &mut contacts {
                    c.name = c
                        .name
                        .take()
                        .map(|s| self.sanitize_untrusted("contact_name", &s));
                }
            }
            json_ok(&contacts)
        })();
        self.record_outcome("search_contacts", start, None, false, res)
    }

    #[tool(
        description = "Search or list messages and attachment filenames by FTS5 query, contact/chat, media, or BM25 rank.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn list_messages(
        &self,
        Parameters(args): Parameters<ListMessagesArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let include_locked = self.locked_chats_unlocked().await;
        let res = (|| {
            if let Some(ref chat_jid) = args.chat_jid
                && looks_like_jid_or_phone(chat_jid)
            {
                self.check_chat_read(chat_jid)?;
            }
            let after = parse_opt_iso8601(args.after.as_deref(), "after")?;
            let before = parse_opt_iso8601(args.before.as_deref(), "before")?;
            let sort_by = MessageSortBy::parse(args.sort_by.as_deref());
            let raw_query = args.query.clone();
            let max_chars = args.max_content_chars;
            let include_context = args.include_context.unwrap_or(false);
            let ctx_before = args.context_before.unwrap_or(1);
            let ctx_after = args.context_after.unwrap_or(1);

            let messages = self
                .store
                .list_messages(&MessageQuery {
                    after,
                    before,
                    sender_phone_number: args.sender_phone_number,
                    chat_jid: args.chat_jid,
                    query: args.query,
                    media_type: args.media_type,
                    from_me: args.from_me,
                    sort_by,
                    max_content_chars: None,
                    allowed_chats: self.security.allowed_chats.clone(),
                    include_locked,
                    starred_only: args.starred_only.unwrap_or(false),
                    limit: args.limit.unwrap_or(20),
                    page: args.page.unwrap_or(0),
                })
                .map_err(to_mcp_err)?;

            let items = if include_context {
                self.expand_message_contexts(
                    messages,
                    ctx_before,
                    ctx_after,
                    raw_query.as_deref(),
                    max_chars,
                    include_locked,
                )
            } else {
                messages
                    .into_iter()
                    .map(|m| {
                        ListMessagesItem::Plain(self.scrub_message_with_snippet(
                            m,
                            raw_query.as_deref(),
                            max_chars,
                        ))
                    })
                    .collect()
            };
            json_ok(&items)
        })();
        self.record_outcome("list_messages", start, None, false, res)
    }

    #[tool(
        description = "List WhatsApp chats sorted by last activity or name (excludes status broadcasts by default).",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn list_chats(
        &self,
        Parameters(args): Parameters<ListChatsArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let include_locked = self.locked_chats_unlocked().await;
        let res = (|| {
            let locked_only = args.locked_only.unwrap_or(false);
            if locked_only && !include_locked {
                return json_ok(&Vec::<ChatSummary>::new());
            }
            let chats = self
                .store
                .list_chats_query(&ChatListQuery {
                    query: args.query,
                    limit: args.limit.unwrap_or(20),
                    page: args.page.unwrap_or(0),
                    include_last_message: args.include_last_message.unwrap_or(true),
                    sort_by: ChatSortBy::parse(args.sort_by.as_deref()),
                    include_broadcasts: args.include_broadcasts.unwrap_or(false),
                    unread_only: args.unread_only.unwrap_or(false),
                    include_archived: args.include_archived.unwrap_or(true),
                    archived_only: args.archived_only.unwrap_or(false),
                    include_locked,
                    locked_only,
                    allowed_chats: self.security.allowed_chats.clone(),
                })
                .map_err(to_mcp_err)?;
            let scrubbed: Vec<ChatSummary> =
                chats.into_iter().map(|c| self.scrub_chat(c)).collect();
            json_ok(&scrubbed)
        })();
        self.record_outcome("list_chats", start, None, false, res)
    }

    #[tool(
        description = "Get WhatsApp chat metadata by JID.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn get_chat(
        &self,
        Parameters(args): Parameters<GetChatArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let chat_jid = args.chat_jid.clone();
        let include_locked = self.locked_chats_unlocked().await;
        let res = (|| {
            self.check_chat_read(&args.chat_jid)?;
            let chat = self
                .store
                .get_chat_with_lock(
                    &args.chat_jid,
                    args.include_last_message.unwrap_or(true),
                    include_locked,
                )
                .map_err(to_mcp_err)?
                .map(|c| self.scrub_chat(c));
            json_ok(&chat)
        })();
        self.record_outcome("get_chat", start, Some(&chat_jid), false, res)
    }

    #[tool(
        description = "Get direct WhatsApp chat metadata by contact phone number.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn get_direct_chat_by_contact(
        &self,
        Parameters(args): Parameters<GetDirectChatByContactArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let phone = args.sender_phone_number.clone();
        let include_locked = self.locked_chats_unlocked().await;
        let res = (|| {
            self.check_chat_read(&args.sender_phone_number)?;
            let chat = self
                .store
                .get_direct_chat_by_contact_with_lock(&args.sender_phone_number, include_locked)
                .map_err(to_mcp_err)?;
            if let Some(ref c) = chat {
                self.check_chat_read(&c.jid)?;
            }
            let chat = chat.map(|c| self.scrub_chat(c));
            json_ok(&chat)
        })();
        self.record_outcome(
            "get_direct_chat_by_contact",
            start,
            Some(&phone),
            false,
            res,
        )
    }

    #[tool(
        description = "Get all WhatsApp chats involving a contact JID.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub async fn get_contact_chats(
        &self,
        Parameters(args): Parameters<GetContactChatsArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.jid.clone();
        let include_locked = self.locked_chats_unlocked().await;
        let res = (|| {
            let chats = self
                .store
                .get_contact_chats_scoped_with_lock(
                    &args.jid,
                    args.limit.unwrap_or(20),
                    args.page.unwrap_or(0),
                    self.security.allowed_chats.as_ref(),
                    include_locked,
                )
                .map_err(to_mcp_err)?;
            let scrubbed: Vec<ChatSummary> =
                chats.into_iter().map(|c| self.scrub_chat(c)).collect();
            json_ok(&scrubbed)
        })();
        self.record_outcome("get_contact_chats", start, Some(&target), false, res)
    }
}

impl WhatsAppMcpServer {
    fn expand_message_contexts(
        &self,
        messages: Vec<MessageRecord>,
        ctx_before: usize,
        ctx_after: usize,
        snippet_query: Option<&str>,
        max_chars: Option<usize>,
        include_locked: bool,
    ) -> Vec<ListMessagesItem> {
        let mut cache: HashMap<(String, String), Option<MessageContext>> = HashMap::new();
        let mut items = Vec::with_capacity(messages.len());
        let mut fetched = 0usize;
        for m in messages {
            let key = (m.chat_jid.clone(), m.id.clone());
            let cached = if let Some(existing) = cache.get(&key) {
                existing.clone()
            } else if fetched >= MAX_CONTEXT_EXPANSIONS {
                None
            } else {
                fetched += 1;
                let fetched_ctx = self
                    .store
                    .get_message_context_scoped_with_lock(
                        &m.id,
                        ctx_before,
                        ctx_after,
                        Some(&m.chat_jid),
                        self.security.allowed_chats.as_ref(),
                        include_locked,
                    )
                    .ok();
                cache.insert(key, fetched_ctx.clone());
                fetched_ctx
            };
            if let Some(ctx) = cached {
                items.push(ListMessagesItem::WithContext(MessageContext {
                    message: self.scrub_message_with_snippet(ctx.message, snippet_query, max_chars),
                    before: ctx
                        .before
                        .into_iter()
                        .map(|b| self.scrub_message_with_snippet(b, None, max_chars))
                        .collect(),
                    after: ctx
                        .after
                        .into_iter()
                        .map(|a| self.scrub_message_with_snippet(a, None, max_chars))
                        .collect(),
                }));
            } else {
                items.push(ListMessagesItem::Plain(self.scrub_message_with_snippet(
                    m,
                    snippet_query,
                    max_chars,
                )));
            }
        }
        items
    }
}

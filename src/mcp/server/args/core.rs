use rmcp::schemars;
use serde::Deserialize;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct UsageStatsArgs {
    /// Time window in hours to aggregate per-tool telemetry (default 24).
    pub window_hours: Option<u64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct DiscoverToolsArgs {
    /// Natural-language intent or keyword describing the WhatsApp task (English or Spanish).
    pub query: String,
    /// Optional toolset filter (`core`, `messaging`, `media`, `admin`, `groups`, `contacts`, `business`, `automation`).
    pub toolset: Option<String>,
    /// Include tools from disabled toolsets so the caller knows how to enable them (default true).
    pub include_disabled: Option<bool>,
    /// Maximum ranked tools to return (default 8, max 87).
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SearchContactsArgs {
    /// Search term to match against contact names or phone numbers.
    pub query: String,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct ListMessagesArgs {
    /// ISO-8601 lower bound.
    pub after: Option<String>,
    /// ISO-8601 upper bound.
    pub before: Option<String>,
    /// Sender phone, JID, or name.
    pub sender_phone_number: Option<String>,
    /// Chat JID, phone, or name.
    pub chat_jid: Option<String>,
    /// FTS5 text/filename query (prefixes, `"phrases"`, `OR`, `-exclude`).
    pub query: Option<String>,
    /// Media filter (`any`, `text`, `image`, `video`, `audio`, `sticker`, `pdf`, `excel`, `word`, `md`).
    pub media_type: Option<String>,
    /// Outbound (`true`) or inbound (`false`).
    pub from_me: Option<bool>,
    /// `"recent"` (default) or `"relevance"` (BM25).
    pub sort_by: Option<String>,
    /// Max chars per body snippet (min 40).
    pub max_content_chars: Option<usize>,
    /// Max results (default 20, max 200).
    pub limit: Option<usize>,
    /// Zero-based page.
    pub page: Option<usize>,
    /// Include neighboring messages.
    pub include_context: Option<bool>,
    /// Neighbors before match.
    pub context_before: Option<usize>,
    /// Neighbors after match.
    pub context_after: Option<usize>,
    /// Starred only.
    pub starred_only: Option<bool>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct ListChatsArgs {
    /// Filter by chat name or JID.
    pub query: Option<String>,
    /// Max chats to return (default 20, max 200).
    pub limit: Option<usize>,
    /// Zero-based page index (default 0).
    pub page: Option<usize>,
    /// Include latest message preview (default true).
    pub include_last_message: Option<bool>,
    /// Sort order: "last_active" (default) or "name".
    pub sort_by: Option<String>,
    /// Include broadcast/status feeds (default false).
    pub include_broadcasts: Option<bool>,
    /// Return only unread chats (default false).
    pub unread_only: Option<bool>,
    /// Include archived chats (default true).
    pub include_archived: Option<bool>,
    /// Return only archived chats (default false).
    pub archived_only: Option<bool>,
    /// Return only locked chats when unlocked (default false).
    pub locked_only: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetChatArgs {
    /// JID of the chat to retrieve.
    pub chat_jid: String,
    /// Whether to include the latest message (default true).
    pub include_last_message: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetDirectChatByContactArgs {
    /// Phone number with country code to search for.
    pub sender_phone_number: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetContactChatsArgs {
    /// Contact JID to look up shared chats for.
    pub jid: String,
    /// Maximum chats to return (default 20, max 200).
    pub limit: Option<usize>,
    /// Zero-based page number (default 0).
    pub page: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetLastInteractionArgs {
    /// Contact or chat JID to inspect.
    pub jid: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetMessageContextArgs {
    /// Target message ID.
    pub message_id: String,
    /// Number of messages before target (default 5).
    pub before: Option<usize>,
    /// Number of messages after target (default 5).
    pub after: Option<usize>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct UnlockLockedChatsArgs {
    /// Seconds to keep locked chats unlocked in memory (180..=86400, default 360).
    pub ttl_seconds: Option<u64>,
    /// Seconds to wait for browser code entry (default 60, max 180).
    pub wait_seconds: Option<u64>,
    /// Open the local browser unlock window automatically (default true).
    pub open_browser: Option<bool>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct ListCallsArgs {
    /// Maximum number of calls to return (default 20, max 200).
    pub limit: Option<usize>,
    /// Zero-based page number (default 0).
    pub page: Option<usize>,
    /// Return only missed calls (default false).
    pub missed_only: Option<bool>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct ListStatusesArgs {
    /// Optional sender name, phone number, or JID substring filter.
    pub sender: Option<String>,
    /// Optional ISO-8601 timestamp; return statuses strictly after this instant.
    pub after: Option<String>,
    /// Maximum number of statuses to return (default 20, max 200).
    pub limit: Option<usize>,
    /// Zero-based page number (default 0).
    pub page: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PostStatusArgs {
    /// Text body for a text status update (provide either `text` or `media_path`).
    pub text: Option<String>,
    /// Optional ARGB background color integer for text statuses (default dark slate).
    pub background_argb: Option<u32>,
    /// Optional local path to an image or video file for a media status update.
    pub media_path: Option<String>,
    /// Optional caption when posting an image or video status.
    pub caption: Option<String>,
    /// Optional explicit list of recipient phone numbers or JIDs (defaults to known direct contacts).
    pub recipients: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RevokeStatusArgs {
    /// Message ID of your previously posted status update to delete.
    pub message_id: String,
    /// Optional recipient list matching the original status audience.
    pub recipients: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ArchiveChatArgs {
    /// Chat JID or phone number.
    pub chat_jid: String,
    /// `true` to archive, `false` to unarchive.
    pub archived: bool,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PinChatArgs {
    /// Chat JID or phone number.
    pub chat_jid: String,
    /// `true` to pin, `false` to unpin.
    pub pinned: bool,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct MuteChatArgs {
    /// Chat JID or phone number.
    pub chat_jid: String,
    /// `true` to mute, `false` to unmute.
    pub muted: bool,
    /// Optional mute duration in seconds (omit to mute indefinitely when `muted=true`).
    pub duration_seconds: Option<u64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct LockChatArgs {
    /// Chat JID or phone number.
    pub chat_jid: String,
    /// `true` to move chat into restricted/locked chats, `false` to unlock it.
    pub locked: bool,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct StarMessageArgs {
    /// Chat JID containing the message.
    pub chat_jid: String,
    /// Message ID to star or unstar.
    pub message_id: String,
    /// Whether you authored the message (default false).
    pub from_me: Option<bool>,
    /// Optional participant sender JID for group messages.
    pub sender_jid: Option<String>,
    /// `true` to star, `false` to unstar.
    pub starred: bool,
}

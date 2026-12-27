use std::collections::HashSet;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{is_false, is_zero_u32};
use crate::domain::protocol::HealthSnapshot;
use crate::domain::updater::UpdateStatus;

/// Stored emoji reaction on a WhatsApp message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReactionRecord {
    pub sender: String,
    pub emoji: String,
    pub timestamp: DateTime<Utc>,
}

/// Encrypted CDN metadata for the companion audio clip embedded inside an audio sticker.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StickerAudioMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_key: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_sha256: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_enc_sha256: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_length: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_key_timestamp: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds: Option<u32>,
}

/// Stored WhatsApp message metadata and decrypted text/caption content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageRecord {
    pub id: String,
    pub chat_jid: String,
    pub sender: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sender_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_name: Option<String>,
    pub content: String,
    pub timestamp: DateTime<Utc>,
    pub is_from_me: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quoted_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_edited: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_deleted: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_forwarded: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_starred: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_sticker_audio: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reactions: Vec<ReactionRecord>,
    #[serde(skip_serializing)]
    pub direct_path: Option<String>,
    #[serde(skip_serializing)]
    pub media_url: Option<String>,
    #[serde(skip_serializing)]
    pub media_key: Option<Vec<u8>>,
    #[serde(skip_serializing)]
    pub file_sha256: Option<Vec<u8>>,
    #[serde(skip_serializing)]
    pub file_enc_sha256: Option<Vec<u8>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_length: Option<u64>,
    #[serde(default, skip_serializing)]
    pub sticker_audio: Option<Box<StickerAudioMeta>>,
}

/// Summary representation of a chat returned by `list_chats`, `get_chat`, etc.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatSummary {
    pub jid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub is_group: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_message_time: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_sender: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_is_from_me: Option<bool>,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub unread_count: u32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub marked_as_unread: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_archived: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mute_until: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_locked: bool,
}

/// Contact entry stored in SQLite (including LID-resolved entries).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactRecord {
    pub jid: String,
    pub phone_number: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Group overview returned by `list_groups`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupInfo {
    pub jid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub participant_count: Option<u32>,
}

/// Confirmation prompt returned when `--confirm-send` two-step send protection is active.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftConfirmation {
    pub status: String,
    pub confirm_token: String,
    pub expires_in_seconds: u64,
    pub action: String,
    pub recipient: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipient_name: Option<String>,
    pub preview: String,
}

/// Target message surrounded by neighboring messages from the same chat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageContext {
    pub message: MessageRecord,
    pub before: Vec<MessageRecord>,
    pub after: Vec<MessageRecord>,
}

/// Sort order for `list_messages`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageSortBy {
    /// Chronological descending order (`timestamp DESC`).
    #[default]
    Recent,
    /// Best FTS5 BM25 match first (`bm25(messages_fts, 1.0, 2.0) ASC, timestamp DESC`).
    Relevance,
}

impl MessageSortBy {
    /// Parses `"recent"` (default) or `"relevance"` / `"bm25"` / `"score"` / `"rank"`.
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("relevance" | "bm25" | "score" | "rank") => Self::Relevance,
            _ => Self::Recent,
        }
    }
}

/// Query criteria for `list_messages`.
#[derive(Debug, Clone, Default)]
pub struct MessageQuery {
    pub after: Option<DateTime<Utc>>,
    pub before: Option<DateTime<Utc>>,
    pub sender_phone_number: Option<String>,
    pub chat_jid: Option<String>,
    pub query: Option<String>,
    pub media_type: Option<String>,
    pub from_me: Option<bool>,
    pub sort_by: MessageSortBy,
    pub max_content_chars: Option<usize>,
    pub allowed_chats: Option<HashSet<String>>,
    pub include_locked: bool,
    pub starred_only: bool,
    pub limit: usize,
    pub page: usize,
}

/// Query criteria for `list_chats`.
#[derive(Debug, Clone)]
pub struct ChatListQuery {
    pub query: Option<String>,
    pub limit: usize,
    pub page: usize,
    pub include_last_message: bool,
    pub sort_by: ChatSortBy,
    pub include_broadcasts: bool,
    pub unread_only: bool,
    pub include_archived: bool,
    pub archived_only: bool,
    pub include_locked: bool,
    pub locked_only: bool,
    pub allowed_chats: Option<HashSet<String>>,
}

impl Default for ChatListQuery {
    fn default() -> Self {
        Self {
            query: None,
            limit: 20,
            page: 0,
            include_last_message: true,
            sort_by: ChatSortBy::LastActive,
            include_broadcasts: false,
            unread_only: false,
            include_archived: true,
            archived_only: false,
            include_locked: false,
            locked_only: false,
            allowed_chats: None,
        }
    }
}

/// Stored call event record returned by `list_calls`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallRecord {
    pub call_id: String,
    pub caller_jid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caller_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_jid: Option<String>,
    pub is_video: bool,
    pub is_group: bool,
    pub status: String,
    pub timestamp: DateTime<Utc>,
}

/// Temporary locked-chat unlock session status (zero-oracle: never leaks whether locked chats or a secret code exist).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockedChatsStatus {
    pub unlocked: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_in_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unlock_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Query sort key for `list_chats`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChatSortBy {
    #[default]
    LastActive,
    Name,
}

impl ChatSortBy {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("name") => Self::Name,
            _ => Self::LastActive,
        }
    }
}

/// Counts from the local SQLite message index.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreStats {
    pub chats: u64,
    pub messages: u64,
    pub contacts: u64,
    #[serde(default)]
    pub lid_mappings: u64,
    #[serde(default)]
    pub reactions: u64,
}

/// Live status of outbound anti-ban rate limiters, circuit breaker, and kill-switch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboundSafetyStatus {
    pub kill_switch_enabled: bool,
    pub circuit_breaker_open: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub circuit_cooldown_remaining_secs: Option<u64>,
    pub consecutive_gateway_failures: u32,
    pub sends_last_minute: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_sends_per_minute: Option<u32>,
    pub sends_last_24h: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_sends_per_day: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_jitter_ms: Option<u64>,
}

/// Combined health payload returned by `/api/health` and the `get_health` MCP tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthResponse {
    pub protocol: HealthSnapshot,
    pub store: StoreStats,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_status: Option<UpdateStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outbound_safety: Option<OutboundSafetyStatus>,
}

/// Outcome of sending a message, file, voice note, or forward.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendResult {
    pub success: bool,
    pub message_id: Option<String>,
    pub recipient: String,
    pub message: String,
}

/// Outcome of message actions such as react, edit, delete, mark_read, and fetch_history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionResult {
    pub success: bool,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
}

/// Outcome of downloading encrypted media for a message (with optional companion sticker audio and transcription).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadResult {
    pub success: bool,
    pub message: String,
    pub file_path: Option<String>,
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_file_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript: Option<String>,
}

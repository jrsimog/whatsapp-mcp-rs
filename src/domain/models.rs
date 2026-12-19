use std::collections::HashSet;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::domain::protocol::HealthSnapshot;
use crate::domain::updater::UpdateStatus;

fn is_false(v: &bool) -> bool {
    !*v
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

/// Stored emoji reaction on a WhatsApp message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReactionRecord {
    pub sender: String,
    pub emoji: String,
    pub timestamp: DateTime<Utc>,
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
    pub preview: String,
}

/// Target message surrounded by neighboring messages from the same chat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageContext {
    pub message: MessageRecord,
    pub before: Vec<MessageRecord>,
    pub after: Vec<MessageRecord>,
}

/// Query criteria for `list_messages`.
#[derive(Debug, Clone, Default)]
pub struct MessageQuery {
    pub after: Option<DateTime<Utc>>,
    pub before: Option<DateTime<Utc>>,
    pub sender_phone_number: Option<String>,
    pub chat_jid: Option<String>,
    pub query: Option<String>,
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

/// Combined health payload returned by `/api/health` and the `get_health` MCP tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthResponse {
    pub protocol: HealthSnapshot,
    pub store: StoreStats,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_status: Option<UpdateStatus>,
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

/// Outcome of downloading encrypted media for a message (with optional transcription).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadResult {
    pub success: bool,
    pub message: String,
    pub file_path: Option<String>,
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript: Option<String>,
}

/// Clean status/story update record filtered from `status@broadcast`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusUpdateRecord {
    pub id: String,
    pub sender: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sender_name: Option<String>,
    pub content: String,
    pub timestamp: DateTime<Utc>,
    pub is_from_me: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
}

/// Single option vote tally inside [`PollResults`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PollOptionSummary {
    pub name: String,
    pub vote_count: usize,
    pub voters: Vec<String>,
}

/// Decrypted poll tally returned by `get_poll_results`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PollResults {
    pub message_id: String,
    pub chat_jid: String,
    pub question: String,
    pub options: Vec<PollOptionSummary>,
    pub total_votes: usize,
}

/// Participant entry inside [`GroupDetails`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupParticipantInfo {
    pub jid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phone_number: Option<String>,
    pub is_admin: bool,
    pub is_super_admin: bool,
}

/// Full group metadata returned by `get_group_info`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupDetails {
    pub jid: String,
    pub subject: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub participant_count: usize,
    pub participants: Vec<GroupParticipantInfo>,
    pub is_locked: bool,
    pub is_announce: bool,
    pub ephemeral_expiration: u32,
}

/// Pending group join request returned by `get_group_membership_requests`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupMembershipRequestInfo {
    pub jid: String,
    pub timestamp: DateTime<Utc>,
}

/// Blocked contact entry from your own blocklist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockedContactInfo {
    pub jid: String,
}

/// Profile picture lookup outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfilePictureInfo {
    pub jid: String,
    pub has_picture: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
}

/// Subscribed WhatsApp Channel / Newsletter summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewsletterSummary {
    pub jid: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subscriber_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invite_code: Option<String>,
    pub muted: bool,
}

/// WhatsApp Business catalog/collections/order wrapper.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BusinessPayload {
    pub jid: String,
    pub kind: String,
    pub data: serde_json::Value,
}

/// Registration status for a single phone/JID returned by `check_numbers` (`IsOnWhatsApp`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NumberCheckResult {
    pub input: String,
    pub jid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lid: Option<String>,
    pub is_registered: bool,
    pub is_business: bool,
}

/// Outcome of triggering an in-process session relink (`POST /api/auth/relink` / `relink_session`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelinkStatus {
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qr_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connected_jid: Option<String>,
    pub message: String,
}

/// Structured two-layer prompt-injection security report attached to untrusted media/text extractions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UntrustedContentReport {
    pub source_kind: String,
    pub risk_level: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub injection_signals: Vec<String>,
    pub nonce: String,
    pub verification_required: bool,
    pub warning: String,
}

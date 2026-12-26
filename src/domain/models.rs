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

/// Active conversation awaiting a reply from the account owner, ordered by wait duration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnansweredChatSummary {
    pub chat_jid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_name: Option<String>,
    pub is_group: bool,
    pub last_inbound_at: DateTime<Utc>,
    pub waiting_minutes: i64,
    pub unread_count: u32,
    pub last_sender: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_sender_name: Option<String>,
    pub last_message: String,
}

/// Per-participant message volume inside [`ChatAnalytics`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParticipantActivity {
    pub sender_jid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sender_name: Option<String>,
    pub message_count: u64,
}

/// Media category tally inside [`ChatAnalytics`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaTypeCount {
    pub media_type: String,
    pub count: u64,
}

/// Local SQLite conversation analytics computed over an optional day window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatAnalytics {
    pub chat_jid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_name: Option<String>,
    pub total_messages: u64,
    pub inbound_messages: u64,
    pub outbound_messages: u64,
    pub media_messages: u64,
    pub starred_messages: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_message_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_message_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avg_owner_reply_seconds: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub peak_hours_utc: Vec<u8>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub top_participants: Vec<ParticipantActivity>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub media_breakdown: Vec<MediaTypeCount>,
}

/// Outcome of exporting a chat conversation to `markdown`, `jsonl`, or `txt`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatExportResult {
    pub chat_jid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_name: Option<String>,
    pub format: String,
    pub message_count: usize,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript: Option<String>,
}

/// Persisted scheduled outbound message stored in SQLite (`scheduled_messages`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledMessageRecord {
    pub id: String,
    pub recipient: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recipient_name: Option<String>,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<String>,
    pub send_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
    pub status: String,
    pub attempts: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sent_message_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

/// Official shareable WhatsApp audio or video call link created via `voip-control`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallLinkInfo {
    pub token: String,
    pub media: String,
    pub url: String,
}

/// Single WhatsApp Business chat label entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelInfo {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub predefined_id: Option<i32>,
    pub chat_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chat_jids: Vec<String>,
}

/// Snapshot of WhatsApp Business labels and chat memberships.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatLabelsSnapshot {
    pub synced: bool,
    pub labels: Vec<LabelInfo>,
}

/// Linked subgroup inside a WhatsApp Community.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommunitySubgroupInfo {
    pub jid: String,
    pub subject: String,
    pub is_default_announcement_group: bool,
    pub is_general_chat: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub participant_count: Option<u32>,
}

/// Participating WhatsApp Community with optional linked subgroups.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommunitySummary {
    pub jid: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subgroups: Vec<CommunitySubgroupInfo>,
}

/// Group metadata previewed or joined via an invite code or URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupInviteOutcome {
    pub jid: String,
    pub subject: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub participant_count: usize,
    pub joined: bool,
}

/// Single post fetched from a WhatsApp Channel / Newsletter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewsletterMessageSummary {
    pub server_id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    pub timestamp: DateTime<Utc>,
    pub message_type: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reaction_counts: Vec<(String, u64)>,
}

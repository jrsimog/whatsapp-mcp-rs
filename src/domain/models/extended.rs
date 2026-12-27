use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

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

/// Real-time contact presence status reported by WhatsApp.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresenceState {
    Available,
    Unavailable,
    Unknown,
}

/// Point-in-time contact presence lookup result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresenceInfo {
    pub jid: String,
    pub status: PresenceState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_seen: Option<DateTime<Utc>>,
    pub cached: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl PresenceInfo {
    /// Builds a [`PresenceState::Unknown`] result, storing `None` when `note` is blank.
    pub fn unknown(jid: impl Into<String>, note: impl Into<String>) -> Self {
        let note_str = note.into();
        Self {
            jid: jid.into(),
            status: PresenceState::Unknown,
            last_seen: None,
            cached: false,
            note: if note_str.trim().is_empty() {
                None
            } else {
                Some(note_str)
            },
        }
    }
}

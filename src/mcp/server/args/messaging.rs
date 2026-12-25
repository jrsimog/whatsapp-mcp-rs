use rmcp::schemars;
use serde::{Deserialize, Serialize};

use crate::domain::models::{MessageContext, MessageRecord};

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct BusinessOrderArgs {
    /// Business account phone number or JID.
    pub jid: String,
    /// Order ID.
    pub order_id: String,
    /// Order token from the order message.
    pub token: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SendMessageArgs {
    /// Phone number (with country code) or full WhatsApp JID.
    pub recipient: String,
    /// Message text to send.
    pub message: String,
    /// Optional message ID to quote/reply to within the target chat.
    pub reply_to_message_id: Option<String>,
    /// Optional list of phone numbers or JIDs to mention (`@user`) in group messages.
    pub mentions: Option<Vec<String>>,
    /// Optional typing indicator duration in seconds (0-10, default 0) before sending.
    pub typing_seconds: Option<u8>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SendFileArgs {
    /// Phone number (with country code) or full WhatsApp JID.
    pub recipient: String,
    /// Absolute path to the local file to upload and send.
    pub media_path: String,
    /// Optional caption attached to documents, images, or videos.
    pub caption: Option<String>,
    /// Optional message ID to quote/reply to within the target chat.
    pub reply_to_message_id: Option<String>,
    /// Send uncompressed as an original document attachment.
    pub as_document: Option<bool>,
    /// Wrap image or video as view-once ephemeral media.
    pub view_once: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SendAudioMessageArgs {
    /// Phone number (with country code) or full WhatsApp JID.
    pub recipient: String,
    /// Absolute path to audio file (converted to Ogg Opus voice note if needed).
    pub media_path: String,
    /// Optional message ID to quote within the target chat.
    pub reply_to_message_id: Option<String>,
    /// Wrap voice note as view-once ephemeral audio.
    pub view_once: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SendPollArgs {
    /// Phone number (with country code) or full WhatsApp JID.
    pub recipient: String,
    /// Poll question text.
    pub question: String,
    /// 2 to 12 poll option labels.
    pub options: Vec<String>,
    /// Maximum selectable choices per voter (default 1).
    pub selectable_count: Option<u32>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SendLocationArgs {
    /// Phone number (with country code) or full WhatsApp JID.
    pub recipient: String,
    /// Latitude in decimal degrees (-90.0 to 90.0).
    pub latitude: f64,
    /// Longitude in decimal degrees (-180.0 to 180.0).
    pub longitude: f64,
    /// Optional place name shown on the map pin.
    pub name: Option<String>,
    /// Optional street address shown below the pin name.
    pub address: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SendContactArgs {
    /// Phone number (with country code) or full WhatsApp JID.
    pub recipient: String,
    /// Display name for the shared contact card (vCard FN).
    pub display_name: String,
    /// Contact phone number with country code (e.g. "+15551234567").
    pub phone_number: String,
    /// Optional company or organization name.
    pub organization: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ConfirmSendArgs {
    /// Single-use confirmation token returned by a staged outbound action.
    pub confirm_token: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct DownloadMediaArgs {
    /// WhatsApp message ID containing the media.
    pub message_id: String,
    /// Chat JID containing the message.
    pub chat_jid: String,
    /// Transcribe audio/video locally via Whisper CLI inside anti-injection fencing.
    pub transcribe: Option<bool>,
    /// Return inline MCP image blocks for images, stickers, PDF pages (<=3), or video keyframes (<=3).
    pub inline_image: Option<bool>,
    /// Extract document/PDF text locally (64 KiB cap) inside anti-injection fencing.
    pub extract_text: Option<bool>,
    /// Return inline MCP audio block for audio/video <= 5 MB.
    pub inline_audio: Option<bool>,
    /// Max PDF pages to extract/render (default 10 text / 3 render).
    pub max_pages: Option<u32>,
    /// Max video keyframes when `inline_image` is true (default 3, max 5).
    pub max_frames: Option<u32>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CheckNumbersArgs {
    /// List of 1 to 50 phone numbers (with country code) or JIDs to check against WhatsApp.
    pub phones: Vec<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RelinkSessionArgs {
    /// Seconds to wait for QR generation or pairing completion (default 15, max 180).
    pub wait_seconds: Option<u64>,
    /// Automatically open the local browser QR pairing window (default true).
    pub open_browser: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ReactMessageArgs {
    /// Chat JID containing the target message.
    pub chat_jid: String,
    /// Target message ID.
    pub message_id: String,
    /// Emoji to react with (empty string removes existing reaction).
    pub emoji: String,
    /// Optional original sender JID (helpful in group chats when not stored).
    pub sender_jid: Option<String>,
    /// Whether the target message was sent by your own account (default false).
    pub from_me: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct EditMessageArgs {
    /// Chat JID containing the message to edit.
    pub chat_jid: String,
    /// ID of your previously sent message to edit.
    pub message_id: String,
    /// Replacement message text.
    pub new_text: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct DeleteMessageArgs {
    /// Chat JID containing the message to revoke.
    pub chat_jid: String,
    /// Target message ID to delete for everyone.
    pub message_id: String,
    /// When revoking someone else's message as group admin, supply their JID.
    pub admin_sender_jid: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ForwardMessageArgs {
    /// Chat JID of the original stored message.
    pub source_chat_jid: String,
    /// Message ID to forward.
    pub message_id: String,
    /// Recipient phone number or JID to forward the message to.
    pub target_recipient: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct MarkReadArgs {
    /// Chat JID to mark messages as read in.
    pub chat_jid: String,
    /// List of message IDs to mark read.
    pub message_ids: Vec<String>,
    /// Optional participant JID (required for group read receipts if specific sender).
    pub sender_jid: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct FetchHistoryArgs {
    /// Chat JID to request older messages for from the primary phone.
    pub chat_jid: String,
    /// Number of messages to request (1-100, default 25).
    pub count: Option<u32>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CheckUpdateArgs {
    /// Run release check and staging asynchronously (default true); set false to await completion.
    pub background: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ApplyUpdateArgs {
    /// Set true only after explicit user confirmation to swap the staged binary and restart.
    pub confirm_restart: Option<bool>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct ListUnansweredChatsArgs {
    /// Minimum minutes since the latest inbound message (default 0).
    pub min_wait_minutes: Option<i64>,
    /// Return only 1:1 direct chats (default false).
    pub direct_only: Option<bool>,
    /// Include archived chats (default false).
    pub include_archived: Option<bool>,
    /// Max conversations to return (default 20, max 200).
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ChatAnalyticsArgs {
    /// Chat JID or phone number to analyze.
    pub chat_jid: String,
    /// Optional lookback window in days (omit for all history).
    pub days: Option<u32>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ExportChatArgs {
    /// Chat JID or phone number to export.
    pub chat_jid: String,
    /// Output format: `"markdown"` (default), `"jsonl"`, or `"txt"`.
    pub format: Option<String>,
    /// Optional ISO-8601 start timestamp.
    pub after: Option<String>,
    /// Optional ISO-8601 end timestamp.
    pub before: Option<String>,
    /// Max messages to include (default 200, max 5000).
    pub max_messages: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SendStickerArgs {
    /// Recipient phone number or JID.
    pub recipient: String,
    /// Absolute path to a local `.webp` sticker file (<= 1 MiB).
    pub media_path: String,
    /// Optional local audio clip path (<= 1 MiB) for an audio sticker.
    pub audio_path: Option<String>,
    /// Optional message ID to quote within the target chat.
    pub reply_to_message_id: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RejectCallArgs {
    /// Incoming call ID from `list_calls` or live webhook.
    pub call_id: String,
    /// Caller phone number or JID.
    pub caller_jid: String,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct CreateCallLinkArgs {
    /// Call link type: `"voice"` (default) or `"video"`.
    pub media: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ManageLabelArgs {
    /// Action: `"create"`, `"update"`, or `"delete"`.
    pub action: String,
    /// Label ID (required for update/delete; auto-assigned on create when omitted).
    pub label_id: Option<String>,
    /// Label display name (required for create/update).
    pub name: Option<String>,
    /// Optional WhatsApp label color index.
    pub color: Option<i32>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SetChatLabelsArgs {
    /// Target chat JID or phone number.
    pub chat_jid: String,
    /// Action: `"add"` or `"remove"`.
    pub action: String,
    /// One or more Business label IDs.
    pub label_ids: Vec<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct UpdateGroupSettingsArgs {
    /// Target WhatsApp group JID (`...@g.us`).
    pub group_jid: String,
    /// When true, only admins can post messages.
    pub announce_only: Option<bool>,
    /// When true, only admins can edit group info.
    pub locked_info: Option<bool>,
    /// Disappearing messages timer in seconds (`0` disables; e.g. `86400`, `604800`, `7776000`).
    pub ephemeral_seconds: Option<u32>,
    /// Require admin approval for new members.
    pub membership_approval: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct HandleGroupRequestsArgs {
    /// Target WhatsApp group JID (`...@g.us`).
    pub group_jid: String,
    /// Action: `"approve"` or `"reject"`.
    pub action: String,
    /// Requester phone numbers or JIDs.
    pub participants: Vec<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct JoinGroupInviteArgs {
    /// WhatsApp group invite code or `chat.whatsapp.com/...` URL.
    pub invite: String,
    /// Inspect group metadata without joining (default false).
    pub preview_only: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ManageCommunityArgs {
    /// Action: `"create"`, `"create_subgroup"`, `"link_subgroups"`, `"unlink_subgroups"`, or `"deactivate"`.
    pub action: String,
    /// Community parent JID (`...@g.us`, required except for `create`).
    pub community_jid: Option<String>,
    /// Community or subgroup name (for `create` / `create_subgroup`).
    pub name: Option<String>,
    /// Optional community description (for `create`).
    pub description: Option<String>,
    /// Group JIDs to link or unlink.
    pub subgroup_jids: Option<Vec<String>>,
    /// Initial participant JIDs when creating a subgroup.
    pub participants: Option<Vec<String>>,
    /// Remove orphan members when unlinking subgroups (default false).
    pub remove_orphan_members: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct NewsletterMessagesArgs {
    /// WhatsApp Channel / Newsletter JID (`...@newsletter`).
    pub newsletter_jid: String,
    /// Number of recent posts to fetch (1-50, default 20).
    pub count: Option<u32>,
    /// Optional `server_id` pagination cursor to fetch older posts.
    pub before_server_id: Option<u64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ScheduleMessageArgs {
    /// Recipient phone number or JID.
    pub recipient: String,
    /// Message text to deliver at `send_at`.
    pub message: String,
    /// ISO-8601 future timestamp (provide either `send_at` or `delay_seconds`).
    pub send_at: Option<String>,
    /// Seconds from now before delivery (provide either `delay_seconds` or `send_at`).
    pub delay_seconds: Option<u64>,
    /// Optional message ID to quote within the target chat.
    pub reply_to_message_id: Option<String>,
    /// Optional mentioned JIDs (`@user`).
    pub mentions: Option<Vec<String>>,
}

#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct ListScheduledMessagesArgs {
    /// Optional status filter: `"pending"`, `"sending"`, `"sent"`, `"cancelled"`, `"failed"`, or `"all"`.
    pub status: Option<String>,
    /// Max rows to return (default 25, max 200).
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CancelScheduledMessageArgs {
    /// Scheduled message UUID to cancel.
    pub id: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct OutboundKillSwitchArgs {
    /// `true` pauses all outbound WhatsApp writes immediately; `false` resumes normal delivery.
    pub enabled: bool,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum ListMessagesItem {
    WithContext(MessageContext),
    Plain(MessageRecord),
}

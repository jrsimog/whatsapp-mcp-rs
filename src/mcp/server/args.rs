use rmcp::schemars;
use serde::{Deserialize, Serialize};

use crate::domain::models::{MessageContext, MessageRecord};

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

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct MarkChatAsReadArgs {
    /// Chat JID or phone number.
    pub chat_jid: String,
    /// `true` to mark whole chat read, `false` to mark as unread.
    pub read: bool,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct DeleteMessageForMeArgs {
    /// Chat JID containing the message.
    pub chat_jid: String,
    /// Message ID to delete locally for yourself only.
    pub message_id: String,
    /// Whether you authored the message (default false).
    pub from_me: Option<bool>,
    /// Optional participant sender JID for group messages.
    pub sender_jid: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ClearChatArgs {
    /// Chat JID whose message history will be cleared.
    pub chat_jid: String,
    /// Whether to also delete starred messages (default false).
    pub delete_starred: Option<bool>,
    /// Whether to also delete associated media (default false).
    pub delete_media: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct DeleteChatArgs {
    /// Chat JID to delete from your chat list.
    pub chat_jid: String,
    /// Whether to also delete associated media (default false).
    pub delete_media: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct VotePollArgs {
    /// Chat JID containing the poll.
    pub chat_jid: String,
    /// Poll creation message ID.
    pub poll_message_id: String,
    /// Exact option text(s) to vote for (empty list clears your vote).
    pub selected_options: Vec<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PollResultsArgs {
    /// Chat JID containing the poll.
    pub chat_jid: String,
    /// Poll creation message ID.
    pub poll_message_id: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CreateEventArgs {
    /// Target chat or group JID.
    pub chat_jid: String,
    /// Event title/name.
    pub name: String,
    /// Optional event description.
    pub description: Option<String>,
    /// Optional event start time as Unix seconds.
    pub start_time: Option<i64>,
    /// Optional event end time as Unix seconds.
    pub end_time: Option<i64>,
    /// Optional join/video call link.
    pub join_link: Option<String>,
    /// Whether extra guests are allowed.
    pub extra_guests_allowed: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RespondEventArgs {
    /// Chat or group JID containing the event.
    pub chat_jid: String,
    /// Event creation message ID.
    pub event_message_id: String,
    /// RSVP response: `"going"`, `"not_going"`, or `"maybe"`.
    pub response: String,
    /// Optional number of extra guests.
    pub extra_guest_count: Option<i32>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GroupJidArgs {
    /// Target WhatsApp group JID (`...@g.us`).
    pub group_jid: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CreateGroupArgs {
    /// Subject/title for the new group.
    pub subject: String,
    /// Initial participant phone numbers or JIDs.
    pub participants: Vec<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct UpdateGroupSubjectArgs {
    /// Target WhatsApp group JID (`...@g.us`).
    pub group_jid: String,
    /// New group subject/title.
    pub subject: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct UpdateGroupDescriptionArgs {
    /// Target WhatsApp group JID (`...@g.us`).
    pub group_jid: String,
    /// New group description (omit or empty to clear).
    pub description: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ManageGroupParticipantsArgs {
    /// Target WhatsApp group JID (`...@g.us`).
    pub group_jid: String,
    /// Action to perform: `"add"`, `"remove"`, `"promote"`, or `"demote"`.
    pub action: String,
    /// Participant phone numbers or JIDs.
    pub participants: Vec<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GroupInviteLinkArgs {
    /// Target WhatsApp group JID (`...@g.us`).
    pub group_jid: String,
    /// Whether to revoke and regenerate the invite link (default false).
    pub reset: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SaveContactArgs {
    /// Contact phone number or JID.
    pub jid: String,
    /// Full display name.
    pub full_name: Option<String>,
    /// Optional first name.
    pub first_name: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ContactJidArgs {
    /// Contact phone number or JID.
    pub jid: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SetContactBlockedArgs {
    /// Contact phone number or JID to block or unblock in your own blocklist.
    pub jid: String,
    /// `true` to block, `false` to unblock.
    pub blocked: bool,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ProfilePictureArgs {
    /// Contact or group JID or phone number.
    pub jid: String,
    /// Fetch full resolution image instead of preview thumbnail (default false).
    pub full_resolution: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct UpdateProfileArgs {
    /// Optional new display push name.
    pub push_name: Option<String>,
    /// Optional new profile "About" status text.
    pub status_text: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ManageNewsletterArgs {
    /// WhatsApp Channel / Newsletter JID (`...@newsletter`).
    pub newsletter_jid: String,
    /// Action: `"join"`, `"leave"`, `"mute"`, or `"unmute"`.
    pub action: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct BusinessListArgs {
    /// Business account phone number or JID.
    pub jid: String,
    /// Page size limit (default 20).
    pub limit: Option<u32>,
    /// Optional pagination cursor from previous call.
    pub after: Option<String>,
}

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

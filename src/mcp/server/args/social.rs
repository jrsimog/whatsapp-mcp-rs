use rmcp::schemars;
use serde::Deserialize;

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
pub struct CheckPresenceArgs {
    /// Individual contact phone number, PN JID (`...@s.whatsapp.net`), or LID (`...@lid`). Groups and newsletters are rejected.
    pub jid: String,
    /// Optional active probe wait timeout in seconds (`1..=5`, default `3`).
    pub wait_seconds: Option<u32>,
}

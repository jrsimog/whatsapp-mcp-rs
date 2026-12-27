use serde::Deserialize;

use crate::domain::chat_lock::DEFAULT_UNLOCK_TTL_SECS;

#[derive(Debug, Deserialize)]
pub struct RequestUnlockPayload {
    #[serde(default = "default_unlock_ttl")]
    pub ttl_seconds: u64,
    #[serde(default)]
    pub wait_seconds: u64,
    #[serde(default = "default_true")]
    pub open_browser: bool,
}

fn default_unlock_ttl() -> u64 {
    DEFAULT_UNLOCK_TTL_SECS
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
pub struct VerifyUnlockPayload {
    pub code: String,
    #[serde(default)]
    pub ttl_seconds: Option<u64>,
}

#[derive(Debug, Deserialize)]
pub struct SendPayload {
    pub recipient: String,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub media_path: Option<String>,
    #[serde(default)]
    pub reply_to_message_id: Option<String>,
    #[serde(default)]
    pub mentions: Option<Vec<String>>,
    #[serde(default)]
    pub typing_seconds: u8,
    #[serde(default)]
    pub as_document: bool,
    #[serde(default)]
    pub view_once: bool,
}

#[derive(Debug, Deserialize)]
pub struct SendPollPayload {
    pub recipient: String,
    pub question: String,
    pub options: Vec<String>,
    #[serde(default = "default_poll_selectable")]
    pub selectable_count: u32,
}

fn default_poll_selectable() -> u32 {
    1
}

#[derive(Debug, Deserialize)]
pub struct StatsQuery {
    #[serde(default = "default_window_hours")]
    pub window_hours: u64,
}

fn default_window_hours() -> u64 {
    24
}

#[derive(Debug, Deserialize)]
pub struct SendAudioPayload {
    pub recipient: String,
    pub media_path: String,
    #[serde(default)]
    pub reply_to_message_id: Option<String>,
    #[serde(default)]
    pub view_once: bool,
}

#[derive(Debug, Deserialize)]
pub struct DownloadPayload {
    pub message_id: String,
    pub chat_jid: String,
    #[serde(default)]
    pub transcribe: bool,
}

#[derive(Debug, Deserialize)]
pub struct ReactPayload {
    pub chat_jid: String,
    pub message_id: String,
    pub emoji: String,
    #[serde(default)]
    pub sender_jid: Option<String>,
    #[serde(default)]
    pub from_me: bool,
}

#[derive(Debug, Deserialize)]
pub struct EditPayload {
    pub chat_jid: String,
    pub message_id: String,
    pub new_text: String,
}

#[derive(Debug, Deserialize)]
pub struct DeletePayload {
    pub chat_jid: String,
    pub message_id: String,
    #[serde(default)]
    pub admin_sender_jid: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ForwardPayload {
    pub source_chat_jid: String,
    pub message_id: String,
    pub target_recipient: String,
}

#[derive(Debug, Deserialize)]
pub struct MarkReadPayload {
    pub chat_jid: String,
    pub message_ids: Vec<String>,
    #[serde(default)]
    pub sender_jid: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct FetchHistoryPayload {
    pub chat_jid: String,
    #[serde(default = "default_history_count")]
    pub count: u32,
}

fn default_history_count() -> u32 {
    25
}

#[derive(Debug, Deserialize)]
pub struct TokenQuery {
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub lang: Option<String>,
}

#[derive(Deserialize, Default)]
pub struct RelinkPayload {
    #[serde(default)]
    pub wait_seconds: u64,
    #[serde(default = "default_relink_open_browser")]
    pub open_browser: bool,
}

fn default_relink_open_browser() -> bool {
    true
}

#[derive(Deserialize)]
pub struct UpdateCheckPayload {
    #[serde(default = "default_true")]
    pub background: bool,
}

impl Default for UpdateCheckPayload {
    fn default() -> Self {
        Self { background: true }
    }
}

#[derive(Deserialize, Default)]
pub struct UpdateApplyPayload {
    #[serde(default)]
    pub confirm_restart: bool,
}

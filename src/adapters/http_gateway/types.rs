//! Serializable request body payloads sent to the local HTTP daemon control API.

use serde::Serialize;

#[derive(Serialize)]
pub(super) struct SendRequestBody<'a> {
    pub(super) recipient: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) message: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) media_path: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) reply_to_message_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) mentions: Option<&'a [String]>,
    #[serde(skip_serializing_if = "is_zero_u8")]
    pub(super) typing_seconds: u8,
    #[serde(skip_serializing_if = "is_false")]
    pub(super) as_document: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub(super) view_once: bool,
}

fn is_zero_u8(v: &u8) -> bool {
    *v == 0
}

fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Serialize)]
pub(super) struct SendPollBody<'a> {
    pub(super) recipient: &'a str,
    pub(super) question: &'a str,
    pub(super) options: &'a [String],
    pub(super) selectable_count: u32,
}

#[derive(Serialize)]
pub(super) struct SendAudioBody<'a> {
    pub(super) recipient: &'a str,
    pub(super) media_path: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) reply_to_message_id: Option<&'a str>,
    #[serde(skip_serializing_if = "is_false")]
    pub(super) view_once: bool,
}

#[derive(Serialize)]
pub(super) struct DownloadBody<'a> {
    pub(super) message_id: &'a str,
    pub(super) chat_jid: &'a str,
    pub(super) transcribe: bool,
}

#[derive(Serialize)]
pub(super) struct ReactBody<'a> {
    pub(super) chat_jid: &'a str,
    pub(super) message_id: &'a str,
    pub(super) emoji: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) sender_jid: Option<&'a str>,
    pub(super) from_me: bool,
}

#[derive(Serialize)]
pub(super) struct EditBody<'a> {
    pub(super) chat_jid: &'a str,
    pub(super) message_id: &'a str,
    pub(super) new_text: &'a str,
}

#[derive(Serialize)]
pub(super) struct DeleteBody<'a> {
    pub(super) chat_jid: &'a str,
    pub(super) message_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) admin_sender_jid: Option<&'a str>,
}

#[derive(Serialize)]
pub(super) struct ForwardBody<'a> {
    pub(super) source_chat_jid: &'a str,
    pub(super) message_id: &'a str,
    pub(super) target_recipient: &'a str,
}

#[derive(Serialize)]
pub(super) struct MarkReadBody<'a> {
    pub(super) chat_jid: &'a str,
    pub(super) message_ids: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) sender_jid: Option<&'a str>,
}

#[derive(Serialize)]
pub(super) struct FetchHistoryBody<'a> {
    pub(super) chat_jid: &'a str,
    pub(super) count: u32,
}

#[derive(Serialize)]
pub(super) struct RequestUnlockBody {
    pub(super) ttl_seconds: u64,
    pub(super) wait_seconds: u64,
    pub(super) open_browser: bool,
}

#[derive(Serialize)]
pub(super) struct VerifyUnlockBody<'a> {
    pub(super) code: &'a str,
    pub(super) ttl_seconds: Option<u64>,
}

#[derive(Serialize)]
pub(super) struct EmptyBody {}

//! Core messaging, media, health, and stats HTTP gateway calls.

use super::HttpWhatsAppGateway;
use super::types::{
    DeleteBody, DownloadBody, EditBody, FetchHistoryBody, ForwardBody, MarkReadBody, ReactBody,
    SendAudioBody, SendPollBody, SendRequestBody,
};
use crate::domain::models::{ActionResult, DownloadResult, HealthResponse, SendResult};
use crate::domain::telemetry::UsageSummary;
use crate::error::AppResult;

impl HttpWhatsAppGateway {
    pub(super) async fn impl_health(&self) -> AppResult<HealthResponse> {
        self.get_json("/api/health").await
    }

    pub(super) async fn impl_usage_stats(&self, window_hours: u64) -> AppResult<UsageSummary> {
        self.get_json(&format!("/api/stats?window_hours={window_hours}"))
            .await
    }

    pub(super) async fn impl_send_text(
        &self,
        recipient: &str,
        message: &str,
        reply_to_message_id: Option<&str>,
        mentions: &[String],
        typing_seconds: u8,
    ) -> AppResult<SendResult> {
        let mentions_opt = (!mentions.is_empty()).then_some(mentions);
        self.post_json(
            "/api/send",
            &SendRequestBody {
                recipient,
                message: Some(message),
                media_path: None,
                reply_to_message_id,
                mentions: mentions_opt,
                typing_seconds,
                as_document: false,
                view_once: false,
            },
        )
        .await
    }

    pub(super) async fn impl_send_file(
        &self,
        recipient: &str,
        media_path: &str,
        caption: Option<&str>,
    ) -> AppResult<SendResult> {
        self.impl_send_file_with_options(recipient, media_path, caption, None, false, false)
            .await
    }

    pub(super) async fn impl_send_file_with_reply(
        &self,
        recipient: &str,
        media_path: &str,
        caption: Option<&str>,
        reply_to_message_id: Option<&str>,
    ) -> AppResult<SendResult> {
        self.impl_send_file_with_options(
            recipient,
            media_path,
            caption,
            reply_to_message_id,
            false,
            false,
        )
        .await
    }

    pub(super) async fn impl_send_file_with_options(
        &self,
        recipient: &str,
        media_path: &str,
        caption: Option<&str>,
        reply_to_message_id: Option<&str>,
        as_document: bool,
        view_once: bool,
    ) -> AppResult<SendResult> {
        self.post_json(
            "/api/send",
            &SendRequestBody {
                recipient,
                message: caption,
                media_path: Some(media_path),
                reply_to_message_id,
                mentions: None,
                typing_seconds: 0,
                as_document,
                view_once,
            },
        )
        .await
    }

    pub(super) async fn impl_send_audio(
        &self,
        recipient: &str,
        media_path: &str,
    ) -> AppResult<SendResult> {
        self.impl_send_audio_with_options(recipient, media_path, None, false)
            .await
    }

    pub(super) async fn impl_send_audio_with_options(
        &self,
        recipient: &str,
        media_path: &str,
        reply_to_message_id: Option<&str>,
        view_once: bool,
    ) -> AppResult<SendResult> {
        self.post_json(
            "/api/send-audio",
            &SendAudioBody {
                recipient,
                media_path,
                reply_to_message_id,
                view_once,
            },
        )
        .await
    }

    pub(super) async fn impl_send_sticker(
        &self,
        recipient: &str,
        media_path: &str,
        audio_path: Option<&str>,
        reply_to_message_id: Option<&str>,
    ) -> AppResult<SendResult> {
        self.post_json(
            "/api/send-sticker",
            &serde_json::json!({
                "recipient": recipient,
                "media_path": media_path,
                "audio_path": audio_path,
                "reply_to_message_id": reply_to_message_id,
            }),
        )
        .await
    }

    pub(super) async fn impl_send_poll(
        &self,
        recipient: &str,
        question: &str,
        options: &[String],
        selectable_count: u32,
    ) -> AppResult<SendResult> {
        self.post_json(
            "/api/send-poll",
            &SendPollBody {
                recipient,
                question,
                options,
                selectable_count,
            },
        )
        .await
    }

    pub(super) async fn impl_send_location(
        &self,
        recipient: &str,
        latitude: f64,
        longitude: f64,
        name: Option<&str>,
        address: Option<&str>,
    ) -> AppResult<SendResult> {
        self.post_json(
            "/api/send-location",
            &serde_json::json!({
                "recipient": recipient,
                "latitude": latitude,
                "longitude": longitude,
                "name": name,
                "address": address,
            }),
        )
        .await
    }

    pub(super) async fn impl_send_contact(
        &self,
        recipient: &str,
        display_name: &str,
        phone_number: &str,
        organization: Option<&str>,
    ) -> AppResult<SendResult> {
        self.post_json(
            "/api/send-contact",
            &serde_json::json!({
                "recipient": recipient,
                "display_name": display_name,
                "phone_number": phone_number,
                "organization": organization,
            }),
        )
        .await
    }

    pub(super) async fn impl_download_media(
        &self,
        message_id: &str,
        chat_jid: &str,
        transcribe: bool,
    ) -> AppResult<DownloadResult> {
        self.post_json(
            "/api/download",
            &DownloadBody {
                message_id,
                chat_jid,
                transcribe,
            },
        )
        .await
    }

    pub(super) async fn impl_react_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        emoji: &str,
        sender_jid: Option<&str>,
        from_me: bool,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/react",
            &ReactBody {
                chat_jid,
                message_id,
                emoji,
                sender_jid,
                from_me,
            },
        )
        .await
    }

    pub(super) async fn impl_edit_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        new_text: &str,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/edit",
            &EditBody {
                chat_jid,
                message_id,
                new_text,
            },
        )
        .await
    }

    pub(super) async fn impl_delete_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        admin_sender_jid: Option<&str>,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/delete",
            &DeleteBody {
                chat_jid,
                message_id,
                admin_sender_jid,
            },
        )
        .await
    }

    pub(super) async fn impl_forward_message(
        &self,
        source_chat_jid: &str,
        message_id: &str,
        target_recipient: &str,
    ) -> AppResult<SendResult> {
        self.post_json(
            "/api/forward",
            &ForwardBody {
                source_chat_jid,
                message_id,
                target_recipient,
            },
        )
        .await
    }

    pub(super) async fn impl_mark_read(
        &self,
        chat_jid: &str,
        message_ids: &[String],
        sender_jid: Option<&str>,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/mark-read",
            &MarkReadBody {
                chat_jid,
                message_ids,
                sender_jid,
            },
        )
        .await
    }

    pub(super) async fn impl_fetch_history(
        &self,
        chat_jid: &str,
        count: u32,
    ) -> AppResult<ActionResult> {
        self.post_json("/api/fetch-history", &FetchHistoryBody { chat_jid, count })
            .await
    }
}

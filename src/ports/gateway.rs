use async_trait::async_trait;

use crate::domain::models::{ActionResult, DownloadResult, GroupInfo, HealthResponse, SendResult};
use crate::domain::telemetry::UsageSummary;
use crate::error::AppResult;

/// Port isolating the WhatsApp transport/protocol engine (`whatsapp-rust`, HTTP bridge, or mocks).
#[async_trait]
pub trait WhatsAppGateway: Send + Sync {
    async fn health(&self) -> AppResult<HealthResponse>;

    async fn usage_stats(&self, window_hours: u64) -> AppResult<UsageSummary>;

    async fn send_text(
        &self,
        recipient: &str,
        message: &str,
        reply_to_message_id: Option<&str>,
        mentions: &[String],
        typing_seconds: u8,
    ) -> AppResult<SendResult>;

    async fn send_file(
        &self,
        recipient: &str,
        media_path: &str,
        caption: Option<&str>,
    ) -> AppResult<SendResult>;

    async fn send_audio(&self, recipient: &str, media_path: &str) -> AppResult<SendResult>;

    async fn send_poll(
        &self,
        recipient: &str,
        question: &str,
        options: &[String],
        selectable_count: u32,
    ) -> AppResult<SendResult>;

    async fn download_media(
        &self,
        message_id: &str,
        chat_jid: &str,
        transcribe: bool,
    ) -> AppResult<DownloadResult>;

    async fn react_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        emoji: &str,
        sender_jid: Option<&str>,
        from_me: bool,
    ) -> AppResult<ActionResult>;

    async fn edit_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        new_text: &str,
    ) -> AppResult<ActionResult>;

    async fn delete_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        admin_sender_jid: Option<&str>,
    ) -> AppResult<ActionResult>;

    async fn forward_message(
        &self,
        source_chat_jid: &str,
        message_id: &str,
        target_recipient: &str,
    ) -> AppResult<SendResult>;

    async fn mark_read(
        &self,
        chat_jid: &str,
        message_ids: &[String],
        sender_jid: Option<&str>,
    ) -> AppResult<ActionResult>;

    async fn fetch_history(&self, chat_jid: &str, count: u32) -> AppResult<ActionResult>;

    async fn list_groups(&self) -> AppResult<Vec<GroupInfo>>;
}

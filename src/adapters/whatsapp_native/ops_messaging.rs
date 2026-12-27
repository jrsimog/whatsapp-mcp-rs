//! Messaging operations root: health, stats, text sending, and shared outbound helpers.

mod actions;
mod download;
mod media_send;
mod rich_send;
mod sticker_send;

use chrono::Utc;
use tracing::warn;
use whatsapp_rust::prelude::{Client, Jid};
use whatsapp_rust::protobuf::MessageField;
use whatsapp_rust::waproto::whatsapp as wa;

use super::NativeWhatsAppAdapter;
use crate::domain::jid::normalize_recipient;
use crate::domain::models::{HealthResponse, SendResult};
use crate::domain::telemetry::UsageSummary;
use crate::domain::updater::UpdateState;
use crate::error::{AppError, AppResult};
use crate::storage::sqlite::{SqliteMessageStore, UpsertMessage};

impl NativeWhatsAppAdapter {
    pub(super) async fn impl_health(&self) -> AppResult<HealthResponse> {
        let sess_health =
            SqliteMessageStore::read_session_health_from_session_db(&self.config.session_db_path());
        self.health.update_session_health(sess_health);
        let upd = self.updater.status();
        let update_status = if upd.state == UpdateState::Idle {
            None
        } else {
            Some(upd)
        };
        Ok(HealthResponse {
            protocol: self.health.snapshot(),
            store: self.store.stats()?,
            update_status,
            outbound_safety: None,
        })
    }

    pub(super) async fn impl_usage_stats(&self, window_hours: u64) -> AppResult<UsageSummary> {
        self.store.usage_stats(window_hours, &self.config.store_dir)
    }

    pub(super) async fn impl_send_text(
        &self,
        recipient: &str,
        message: &str,
        reply_to_message_id: Option<&str>,
        mentions: &[String],
        typing_seconds: u8,
    ) -> AppResult<SendResult> {
        if message.trim().is_empty() {
            return Err(AppError::Validation(
                "message text must not be empty".to_string(),
            ));
        }
        let client = self.active_client()?;
        let (norm_jid, jid) = self.parse_send_jid(recipient)?;
        let reply_id = normalize_reply_id(reply_to_message_id);
        let mut normalized_mentions = Vec::with_capacity(mentions.len());
        for m in mentions {
            normalized_mentions.push(normalize_recipient(m)?);
        }

        if typing_seconds > 0 {
            send_typing_indicator(&client, &jid, typing_seconds).await;
        }
        let res = send_text_payload(
            &self.store,
            &client,
            jid,
            &norm_jid,
            message,
            reply_id.as_deref(),
            normalized_mentions,
        )
        .await?;

        let msg_id = res.message_id.to_string();
        self.persist_sent_and_clear_unread(&UpsertMessage {
            id: msg_id.clone(),
            chat_jid: norm_jid.clone(),
            chat_name: None,
            sender: self.own_sender_label(),
            content: message.to_string(),
            timestamp: Utc::now(),
            is_from_me: true,
            media_type: None,
            filename: None,
            mime_type: None,
            quoted_message_id: reply_id,
            is_edited: false,
            is_deleted: false,
            is_forwarded: false,
            direct_path: None,
            media_url: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: None,
            sticker_audio: None,
        })?;

        Ok(SendResult {
            success: true,
            message_id: Some(msg_id),
            recipient: norm_jid,
            message: format!("Message sent to {recipient}"),
        })
    }

    pub(super) fn build_reply_context(
        &self,
        chat_jid: &str,
        reply_id: Option<&str>,
    ) -> Option<wa::ContextInfo> {
        build_reply_context_from_store(&self.store, chat_jid, reply_id)
    }

    pub(super) fn persist_sent_and_clear_unread(&self, record: &UpsertMessage) -> AppResult<()> {
        self.store.upsert_message(record)?;
        self.clear_unread_best_effort(&record.chat_jid);
        Ok(())
    }

    pub(super) fn clear_unread_best_effort(&self, chat_jid: &str) {
        if let Err(err) = self.store.clear_chat_unread(chat_jid) {
            warn!(%err, chat_jid, "failed clearing unread counter");
        }
    }
}

pub(super) fn normalize_reply_id(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn build_reply_context_from_store(
    store: &SqliteMessageStore,
    chat_jid: &str,
    reply_id: Option<&str>,
) -> Option<wa::ContextInfo> {
    let quoted_id = reply_id?;
    let mut ctx = wa::ContextInfo::default();
    ctx.stanza_id = Some(quoted_id.to_string());
    if let Ok(Some(quoted)) = store.get_message_by_id_and_chat(quoted_id, chat_jid)
        && !quoted.is_from_me
    {
        ctx.participant = Some(quoted.sender);
    }
    Some(ctx)
}

async fn send_typing_indicator(client: &Client, jid: &Jid, typing_seconds: u8) {
    let secs = typing_seconds.min(10);
    if let Err(err) = client.chatstate().send_composing(jid).await {
        warn!(%err, "failed sending composing chatstate");
    }
    tokio::time::sleep(std::time::Duration::from_secs(u64::from(secs))).await;
    if let Err(err) = client.chatstate().send_paused(jid).await {
        warn!(%err, "failed sending paused chatstate");
    }
}

async fn send_text_payload(
    store: &SqliteMessageStore,
    client: &Client,
    jid: Jid,
    norm_jid: &str,
    message: &str,
    reply_id: Option<&str>,
    normalized_mentions: Vec<String>,
) -> AppResult<whatsapp_rust::send::SendResult> {
    if reply_id.is_some() || !normalized_mentions.is_empty() {
        let mut ctx = build_reply_context_from_store(store, norm_jid, reply_id).unwrap_or_default();
        if !normalized_mentions.is_empty() {
            ctx.mentioned_jid = normalized_mentions;
        }
        let mut ext = wa::message::ExtendedTextMessage::default();
        ext.text = Some(message.to_string());
        ext.context_info = MessageField::some(ctx);
        let mut proto_msg = wa::Message::default();
        proto_msg.extended_text_message = MessageField::some(ext);
        client
            .send_message(jid, proto_msg)
            .await
            .map_err(|e| AppError::Gateway(format!("failed sending text: {e}")))
    } else {
        client
            .send_text(jid, message)
            .await
            .map_err(|e| AppError::Gateway(format!("failed sending text: {e}")))
    }
}

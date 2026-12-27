//! Message actions: react, edit, revoke, forward, mark-read, and history backfill requests.

use std::str::FromStr;

use chrono::Utc;
use whatsapp_rust::prelude::{EditOptions, Jid, MessageBuilderExt};
use whatsapp_rust::send::RevokeType;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::adapters::whatsapp_native::NativeWhatsAppAdapter;
use crate::adapters::whatsapp_native::media_ops::build_forward_protobuf;
use crate::domain::jid::normalize_recipient;
use crate::domain::models::{ActionResult, SendResult};
use crate::error::{AppError, AppResult};
use crate::storage::sqlite::UpsertMessage;

impl NativeWhatsAppAdapter {
    pub(in crate::adapters::whatsapp_native) async fn impl_react_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        emoji: &str,
        sender_jid: Option<&str>,
        from_me: bool,
    ) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let (norm_chat, chat) = self.parse_jid(chat_jid)?;

        let mut key = wa::MessageKey::default();
        key.remote_jid = Some(norm_chat.clone());
        key.id = Some(message_id.trim().to_string());
        key.from_me = Some(from_me);

        let participant = match sender_jid.map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => Some(normalize_recipient(s)?),
            None => self
                .store
                .get_message_by_id_and_chat(message_id, &norm_chat)?
                .filter(|m| !m.is_from_me)
                .map(|m| m.sender),
        };
        if !from_me && participant.is_some() {
            key.participant = participant;
        }

        let res = client
            .send_reaction_raw(chat, key, emoji.trim())
            .await
            .map_err(|e| AppError::Gateway(format!("failed sending reaction: {e}")))?;

        self.store.upsert_reaction(
            &norm_chat,
            message_id,
            &self.own_sender_label(),
            emoji,
            Utc::now(),
        )?;

        Ok(ActionResult {
            success: true,
            message: if emoji.trim().is_empty() {
                "Reaction removed".to_string()
            } else {
                format!("Reacted with {}", emoji.trim())
            },
            id: Some(res.message_id.to_string()),
        })
    }

    pub(in crate::adapters::whatsapp_native) async fn impl_edit_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        new_text: &str,
    ) -> AppResult<ActionResult> {
        if new_text.trim().is_empty() {
            return Err(AppError::Validation(
                "new_text must not be empty".to_string(),
            ));
        }
        let client = self.active_client()?;
        let (norm_chat, chat) = self.parse_jid(chat_jid)?;

        let res = client
            .edit_message_raw(
                chat,
                message_id.trim(),
                wa::Message::text(new_text),
                EditOptions::default(),
            )
            .await
            .map_err(|e| AppError::Gateway(format!("failed editing message: {e}")))?;

        self.store
            .apply_message_edit(&norm_chat, message_id, new_text)?;

        Ok(ActionResult {
            success: true,
            message: format!("Edited message {message_id}"),
            id: Some(res.message_id.to_string()),
        })
    }

    pub(in crate::adapters::whatsapp_native) async fn impl_delete_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        admin_sender_jid: Option<&str>,
    ) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let (norm_chat, chat) = self.parse_jid(chat_jid)?;

        let revoke_type = match admin_sender_jid.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw_sender) => {
                let (_, sender_jid) = self.parse_jid(raw_sender)?;
                RevokeType::Admin {
                    original_sender: sender_jid,
                }
            }
            None => RevokeType::Sender,
        };

        let res = client
            .revoke_message_raw(chat, message_id.trim(), revoke_type)
            .await
            .map_err(|e| AppError::Gateway(format!("failed revoking message: {e}")))?;

        self.store.mark_message_deleted(&norm_chat, message_id)?;

        Ok(ActionResult {
            success: true,
            message: format!("Revoked message {message_id}"),
            id: Some(res.message_id.to_string()),
        })
    }

    pub(in crate::adapters::whatsapp_native) async fn impl_forward_message(
        &self,
        source_chat_jid: &str,
        message_id: &str,
        target_recipient: &str,
    ) -> AppResult<SendResult> {
        let client = self.active_client()?;
        let norm_src = normalize_recipient(source_chat_jid)?;
        let (norm_target, target_jid) = self.parse_send_jid(target_recipient)?;

        let record = self
            .store
            .get_message_by_id_and_chat(message_id, &norm_src)?
            .ok_or_else(|| {
                AppError::NotFound(format!(
                    "source message '{message_id}' in chat '{norm_src}' not found"
                ))
            })?;

        let proto_msg = build_forward_protobuf(&record)?;
        let res = client
            .send_message(target_jid, proto_msg)
            .await
            .map_err(|e| AppError::Gateway(format!("failed forwarding message: {e}")))?;

        let new_id = res.message_id.to_string();
        self.persist_sent_and_clear_unread(&UpsertMessage {
            id: new_id.clone(),
            chat_jid: norm_target.clone(),
            chat_name: None,
            sender: self.own_sender_label(),
            content: record.content,
            timestamp: Utc::now(),
            is_from_me: true,
            media_type: record.media_type,
            filename: record.filename,
            mime_type: record.mime_type,
            quoted_message_id: None,
            is_edited: false,
            is_deleted: false,
            is_forwarded: true,
            direct_path: record.direct_path,
            media_url: record.media_url,
            media_key: record.media_key,
            file_sha256: record.file_sha256,
            file_enc_sha256: record.file_enc_sha256,
            file_length: record.file_length,
            sticker_audio: record.sticker_audio,
        })?;

        Ok(SendResult {
            success: true,
            message_id: Some(new_id),
            recipient: norm_target,
            message: format!("Forwarded message {message_id} to {target_recipient}"),
        })
    }

    pub(in crate::adapters::whatsapp_native) async fn impl_mark_read(
        &self,
        chat_jid: &str,
        message_ids: &[String],
        sender_jid: Option<&str>,
    ) -> AppResult<ActionResult> {
        if message_ids.is_empty() {
            return Err(AppError::Validation(
                "message_ids must contain at least one ID".to_string(),
            ));
        }
        let client = self.active_client()?;
        let (_, chat) = self.parse_jid(chat_jid)?;
        let sender = match sender_jid.map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => Some(self.parse_jid(s)?.1),
            None => None,
        };
        let refs: Vec<&str> = message_ids.iter().map(String::as_str).collect();

        client
            .mark_as_read(&chat, sender.as_ref(), &refs)
            .await
            .map_err(|e| AppError::Gateway(format!("failed marking messages as read: {e}")))?;

        self.clear_unread_best_effort(chat_jid);

        Ok(ActionResult {
            success: true,
            message: format!("Marked {} message(s) as read", message_ids.len()),
            id: None,
        })
    }

    pub(in crate::adapters::whatsapp_native) async fn impl_fetch_history(
        &self,
        chat_jid: &str,
        count: u32,
    ) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let (norm_chat, chat) = self.parse_jid(chat_jid)?;
        let oldest = self
            .store
            .get_oldest_message_in_chat(&norm_chat)?
            .ok_or_else(|| {
                AppError::NotFound(format!(
                    "no stored anchor message found for chat '{norm_chat}'"
                ))
            })?;

        let anchor_chat = Jid::from_str(&oldest.chat_jid).unwrap_or(chat);
        let req_id = client
            .fetch_message_history(
                &anchor_chat,
                &oldest.id,
                oldest.is_from_me,
                oldest.timestamp.timestamp_millis(),
                count.clamp(1, 100) as i32,
            )
            .await
            .map_err(|e| AppError::Gateway(format!("failed requesting history sync: {e}")))?;

        Ok(ActionResult {
            success: true,
            message: format!(
                "Requested {} older messages for {norm_chat} before {}",
                count.clamp(1, 100),
                oldest.id
            ),
            id: Some(req_id),
        })
    }
}

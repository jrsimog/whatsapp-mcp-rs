//! Outbound file and voice-note sending operations (stickers live in `sticker_send.rs`).

use std::path::Path;

use chrono::Utc;
use whatsapp_rust::wacore::download::MediaType;

use super::normalize_reply_id;
use crate::adapters::whatsapp_native::NativeWhatsAppAdapter;
use crate::adapters::whatsapp_native::media_ops::meta_from_upload;
use crate::domain::media::{
    MediaCategory, MediaInfo, UploadedMediaMeta, build_media_message_with_context, detect_media,
    force_document_category, sanitize_filename, wrap_view_once,
};
use crate::domain::models::{SendResult, StickerAudioMeta};
use crate::error::{AppError, AppResult};
use crate::storage::sqlite::UpsertMessage;

impl NativeWhatsAppAdapter {
    pub(in crate::adapters::whatsapp_native) async fn impl_send_file(
        &self,
        recipient: &str,
        media_path: &str,
        caption: Option<&str>,
    ) -> AppResult<SendResult> {
        self.impl_send_file_with_reply(recipient, media_path, caption, None)
            .await
    }

    pub(in crate::adapters::whatsapp_native) async fn impl_send_file_with_reply(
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

    pub(in crate::adapters::whatsapp_native) async fn impl_send_file_with_options(
        &self,
        recipient: &str,
        media_path: &str,
        caption: Option<&str>,
        reply_to_message_id: Option<&str>,
        as_document: bool,
        view_once: bool,
    ) -> AppResult<SendResult> {
        if as_document && view_once {
            return Err(AppError::Validation(
                "as_document and view_once cannot both be true".to_string(),
            ));
        }
        let client = self.active_client()?;
        let (norm_jid, jid) = self.parse_send_jid(recipient)?;
        let reply_id = normalize_reply_id(reply_to_message_id);
        let context_info = self.build_reply_context(&norm_jid, reply_id.as_deref());
        let (bytes, media_info) =
            read_and_classify_media(media_path, as_document, view_once).await?;
        let upload = client
            .upload(
                bytes,
                media_info.category.to_wa_media_type(),
                Default::default(),
            )
            .await
            .map_err(|e| {
                AppError::Gateway(format!("failed uploading media '{media_path}': {e}"))
            })?;

        let meta = meta_from_upload(&upload);
        let base_msg = build_media_message_with_context(
            &media_info,
            caption,
            meta.clone(),
            false,
            context_info,
        );
        let proto_msg = if view_once {
            wrap_view_once(base_msg)
        } else {
            base_msg
        };
        let res = client
            .send_message(jid, proto_msg)
            .await
            .map_err(|e| AppError::Gateway(format!("failed sending media message: {e}")))?;

        let msg_id = res.message_id.to_string();
        self.persist_sent_and_clear_unread(&media_upsert_record(
            &msg_id,
            &norm_jid,
            self.own_sender_label(),
            caption.unwrap_or(""),
            &media_info,
            media_info.category.as_str(),
            reply_id,
            meta,
            None,
        ))?;

        Ok(SendResult {
            success: true,
            message_id: Some(msg_id),
            recipient: norm_jid,
            message: format!(
                "{} sent to {recipient} ({})",
                media_info.file_name, media_info.mime_type
            ),
        })
    }

    pub(in crate::adapters::whatsapp_native) async fn impl_send_audio(
        &self,
        recipient: &str,
        media_path: &str,
    ) -> AppResult<SendResult> {
        self.impl_send_audio_with_options(recipient, media_path, None, false)
            .await
    }

    pub(in crate::adapters::whatsapp_native) async fn impl_send_audio_with_options(
        &self,
        recipient: &str,
        media_path: &str,
        reply_to_message_id: Option<&str>,
        view_once: bool,
    ) -> AppResult<SendResult> {
        let client = self.active_client()?;
        let (norm_jid, jid) = self.parse_send_jid(recipient)?;
        let reply_id = normalize_reply_id(reply_to_message_id);
        let context_info = self.build_reply_context(&norm_jid, reply_id.as_deref());
        let (bytes, file_name) = self.load_voice_note_bytes(media_path).await?;
        let media_info = MediaInfo {
            category: MediaCategory::Audio,
            mime_type: "audio/ogg; codecs=opus".to_string(),
            file_name,
        };

        let upload = client
            .upload(bytes, MediaType::Audio, Default::default())
            .await
            .map_err(|e| AppError::Gateway(format!("failed uploading audio: {e}")))?;

        let meta = meta_from_upload(&upload);
        let base_msg =
            build_media_message_with_context(&media_info, None, meta.clone(), true, context_info);
        let proto_msg = if view_once {
            wrap_view_once(base_msg)
        } else {
            base_msg
        };
        let res = client
            .send_message(jid, proto_msg)
            .await
            .map_err(|e| AppError::Gateway(format!("failed sending voice note: {e}")))?;

        let msg_id = res.message_id.to_string();
        self.persist_sent_and_clear_unread(&media_upsert_record(
            &msg_id,
            &norm_jid,
            self.own_sender_label(),
            "",
            &media_info,
            "audio",
            reply_id,
            meta,
            None,
        ))?;

        Ok(SendResult {
            success: true,
            message_id: Some(msg_id),
            recipient: norm_jid,
            message: format!("Audio voice note sent to {recipient}"),
        })
    }

    async fn load_voice_note_bytes(&self, media_path: &str) -> AppResult<(Vec<u8>, String)> {
        let src_path = Path::new(media_path);
        if !src_path.exists() {
            return Err(AppError::NotFound(format!(
                "audio file '{media_path}' does not exist"
            )));
        }
        let ext = src_path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase());
        let (upload_path, tmp_guard) = if matches!(ext.as_deref(), Some("ogg" | "opus")) {
            (src_path.to_path_buf(), None)
        } else {
            let converted = self.convert_to_ogg_opus(src_path).await?;
            let path = converted.path().to_path_buf();
            (path, Some(converted))
        };
        let bytes = tokio::fs::read(&upload_path).await?;
        drop(tmp_guard);
        let file_name = sanitize_filename(
            src_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("voice.ogg"),
        );
        Ok((bytes, file_name))
    }
}

async fn read_and_classify_media(
    media_path: &str,
    as_document: bool,
    view_once: bool,
) -> AppResult<(Vec<u8>, MediaInfo)> {
    let path = Path::new(media_path);
    let bytes = tokio::fs::read(path).await.map_err(|e| {
        AppError::NotFound(format!("failed reading media file '{media_path}': {e}"))
    })?;
    let detected = detect_media(path, &bytes[..bytes.len().min(32)]);
    let media_info = if as_document {
        force_document_category(detected)
    } else {
        detected
    };
    if view_once && media_info.category == MediaCategory::Document {
        return Err(AppError::Validation(
            "view_once is only supported for images, videos, or voice notes".to_string(),
        ));
    }
    Ok((bytes, media_info))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn media_upsert_record(
    msg_id: &str,
    norm_jid: &str,
    sender: String,
    content: &str,
    media_info: &MediaInfo,
    media_type_label: &str,
    quoted_message_id: Option<String>,
    meta: UploadedMediaMeta,
    sticker_audio: Option<Box<StickerAudioMeta>>,
) -> UpsertMessage {
    UpsertMessage {
        id: msg_id.to_string(),
        chat_jid: norm_jid.to_string(),
        chat_name: None,
        sender,
        content: content.to_string(),
        timestamp: Utc::now(),
        is_from_me: true,
        media_type: Some(media_type_label.to_string()),
        filename: Some(media_info.file_name.clone()),
        mime_type: Some(media_info.mime_type.clone()),
        quoted_message_id,
        is_edited: false,
        is_deleted: false,
        is_forwarded: false,
        direct_path: Some(meta.direct_path),
        media_url: Some(meta.url),
        media_key: Some(meta.media_key),
        file_sha256: Some(meta.file_sha256),
        file_enc_sha256: Some(meta.file_enc_sha256),
        file_length: Some(meta.file_length),
        sticker_audio,
    }
}

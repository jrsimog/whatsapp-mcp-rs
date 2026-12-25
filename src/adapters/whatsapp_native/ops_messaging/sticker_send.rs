//! Outbound static, animated, and companion-audio sticker sending operations.

use std::path::Path;

use whatsapp_rust::prelude::Client;
use whatsapp_rust::wacore::download::MediaType;

use super::media_send::media_upsert_record;
use super::normalize_reply_id;
use crate::adapters::whatsapp_native::NativeWhatsAppAdapter;
use crate::adapters::whatsapp_native::media_ops::meta_from_upload;
use crate::domain::media::{
    MediaCategory, MediaInfo, UploadedMediaMeta, build_sticker_message_with_audio, detect_media,
    is_animated_webp, sanitize_filename,
};
use crate::domain::models::{SendResult, StickerAudioMeta};
use crate::error::{AppError, AppResult};

type StickerUploadBundle = (
    UploadedMediaMeta,
    Option<(UploadedMediaMeta, String)>,
    Option<Box<StickerAudioMeta>>,
);

impl NativeWhatsAppAdapter {
    pub(in crate::adapters::whatsapp_native) async fn impl_send_sticker(
        &self,
        recipient: &str,
        media_path: &str,
        audio_path: Option<&str>,
        reply_to_message_id: Option<&str>,
    ) -> AppResult<SendResult> {
        let (bytes, file_name) = read_and_validate_sticker_webp(media_path).await?;
        let prepared_audio = match audio_path.map(str::trim).filter(|s| !s.is_empty()) {
            Some(aud_path) => Some(self.prepare_sticker_audio(aud_path).await?),
            None => None,
        };
        let client = self.active_client()?;
        let (norm_jid, jid) = self.parse_send_jid(recipient)?;
        let reply_id = normalize_reply_id(reply_to_message_id);
        let context_info = self.build_reply_context(&norm_jid, reply_id.as_deref());
        let animated = is_animated_webp(&bytes);
        let (meta, audio_upload_pair, stored_audio) =
            upload_sticker_with_optional_audio(&client, bytes, prepared_audio).await?;
        let has_audio = audio_upload_pair.is_some();
        let proto_msg = build_sticker_message_with_audio(
            meta.clone(),
            animated,
            audio_upload_pair
                .as_ref()
                .map(|(m, mime)| (m.clone(), mime.as_str())),
            context_info,
        );
        let res = client
            .send_message(jid, proto_msg)
            .await
            .map_err(|e| AppError::Gateway(format!("failed sending sticker: {e}")))?;

        let msg_id = res.message_id.to_string();
        let media_info = MediaInfo {
            category: MediaCategory::Image,
            mime_type: "image/webp".to_string(),
            file_name,
        };
        let summary = if has_audio {
            "[Audio Sticker]"
        } else {
            "[Sticker]"
        };
        self.persist_sent_and_clear_unread(&media_upsert_record(
            &msg_id,
            &norm_jid,
            self.own_sender_label(),
            summary,
            &media_info,
            "sticker",
            reply_id,
            meta,
            stored_audio,
        ))?;

        let label = if has_audio {
            "Audio sticker"
        } else {
            "Sticker"
        };
        Ok(SendResult {
            success: true,
            message_id: Some(msg_id),
            recipient: norm_jid,
            message: format!("{label} sent to {recipient}"),
        })
    }

    async fn prepare_sticker_audio(&self, audio_path: &str) -> AppResult<(Vec<u8>, String)> {
        let src_path = Path::new(audio_path);
        let raw_bytes = tokio::fs::read(src_path).await.map_err(|e| {
            AppError::NotFound(format!(
                "failed reading sticker audio file '{audio_path}': {e}"
            ))
        })?;
        if raw_bytes.is_empty() {
            return Err(AppError::Validation(format!(
                "sticker audio file '{audio_path}' must not be empty"
            )));
        }
        let detected = detect_media(src_path, &raw_bytes[..raw_bytes.len().min(32)]);
        if detected.category != MediaCategory::Audio {
            return Err(AppError::Validation(format!(
                "sticker audio file '{audio_path}' must be a valid audio clip (.ogg, .opus, .mp3, .m4a, .aac, .flac, .wav)"
            )));
        }
        let (final_bytes, final_mime) =
            if detected.mime_type.starts_with("audio/ogg") || raw_bytes.starts_with(b"OggS") {
                (raw_bytes, "audio/ogg; codecs=opus".to_string())
            } else {
                self.convert_or_fallback_sticker_audio(src_path, raw_bytes, detected.mime_type)
                    .await?
            };
        if final_bytes.len() > 1_048_576 {
            return Err(AppError::Validation(format!(
                "sticker audio clip '{audio_path}' ({} bytes) exceeds 1 MiB WhatsApp audio-sticker limit",
                final_bytes.len()
            )));
        }
        Ok((final_bytes, final_mime))
    }

    async fn convert_or_fallback_sticker_audio(
        &self,
        src_path: &Path,
        raw_bytes: Vec<u8>,
        detected_mime: String,
    ) -> AppResult<(Vec<u8>, String)> {
        match self.convert_to_ogg_opus(src_path).await {
            Ok(converted) => {
                let bytes = tokio::fs::read(converted.path()).await?;
                drop(converted);
                Ok((bytes, "audio/ogg; codecs=opus".to_string()))
            }
            Err(err) => {
                if matches!(
                    detected_mime.as_str(),
                    "audio/mpeg" | "audio/mp4" | "audio/aac"
                ) {
                    Ok((raw_bytes, detected_mime))
                } else {
                    Err(err)
                }
            }
        }
    }
}

async fn read_and_validate_sticker_webp(media_path: &str) -> AppResult<(Vec<u8>, String)> {
    let path = Path::new(media_path);
    let bytes = tokio::fs::read(path).await.map_err(|e| {
        AppError::NotFound(format!("failed reading sticker file '{media_path}': {e}"))
    })?;
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return Err(AppError::Validation(format!(
            "sticker file '{media_path}' must be a valid RIFF WebP (.webp) image"
        )));
    }
    if bytes.len() > 1_048_576 {
        return Err(AppError::Validation(format!(
            "sticker file '{media_path}' exceeds 1 MiB WhatsApp sticker limit"
        )));
    }
    let file_name = sanitize_filename(
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("sticker.webp"),
    );
    Ok((bytes, file_name))
}

async fn upload_sticker_with_optional_audio(
    client: &Client,
    bytes: Vec<u8>,
    prepared_audio: Option<(Vec<u8>, String)>,
) -> AppResult<StickerUploadBundle> {
    match prepared_audio {
        Some((aud_bytes, aud_mime)) => {
            let (stk_up, aud_up) = tokio::try_join!(
                client.upload(bytes, MediaType::Sticker, Default::default()),
                client.upload(aud_bytes, MediaType::Audio, Default::default()),
            )
            .map_err(|e| AppError::Gateway(format!("failed uploading audio sticker: {e}")))?;
            let stk_meta = meta_from_upload(&stk_up);
            let aud_meta = meta_from_upload(&aud_up);
            let stored = StickerAudioMeta {
                url: Some(aud_meta.url.clone()),
                direct_path: Some(aud_meta.direct_path.clone()),
                media_key: Some(aud_meta.media_key.clone()),
                file_sha256: Some(aud_meta.file_sha256.clone()),
                file_enc_sha256: Some(aud_meta.file_enc_sha256.clone()),
                file_length: Some(aud_meta.file_length),
                mime_type: Some(aud_mime.clone()),
                media_key_timestamp: Some(aud_meta.media_key_timestamp),
                seconds: None,
            };
            Ok((stk_meta, Some((aud_meta, aud_mime)), Some(Box::new(stored))))
        }
        None => {
            let upload = client
                .upload(bytes, MediaType::Sticker, Default::default())
                .await
                .map_err(|e| AppError::Gateway(format!("failed uploading sticker: {e}")))?;
            Ok((meta_from_upload(&upload), None, None))
        }
    }
}

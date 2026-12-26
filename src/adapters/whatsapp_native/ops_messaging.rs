use std::path::Path;
use std::str::FromStr;

use chrono::Utc;
use tracing::warn;
use whatsapp_rust::download::DownloadParams;
use whatsapp_rust::prelude::{EditOptions, Jid, MessageBuilderExt};
use whatsapp_rust::protobuf::MessageField;
use whatsapp_rust::send::RevokeType;
use whatsapp_rust::wacore::download::MediaType;
use whatsapp_rust::waproto::whatsapp as wa;

use super::NativeWhatsAppAdapter;
use super::extractor::{escape_vcard_value, format_contact_card, format_location};
use super::media_ops::{build_forward_protobuf, meta_from_upload, transcribe_audio_local};
use crate::domain::jid::normalize_recipient;
use crate::domain::media::{
    MediaCategory, build_media_message_with_context, build_sticker_message_with_audio,
    detect_media, download_filename, extension_for_mime, force_document_category, is_animated_webp,
    sanitize_filename, wrap_view_once,
};
use crate::domain::models::{
    ActionResult, DownloadResult, HealthResponse, SendResult, StickerAudioMeta,
};
use crate::domain::security::enforce_private_file;
use crate::domain::telemetry::UsageSummary;
use crate::domain::updater::UpdateState;
use crate::error::{AppError, AppResult};
use crate::storage::sqlite::{SqliteMessageStore, StoredPoll, UpsertMessage};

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
        let reply_id = reply_to_message_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let mut normalized_mentions = Vec::with_capacity(mentions.len());
        for m in mentions {
            normalized_mentions.push(normalize_recipient(m)?);
        }

        if typing_seconds > 0 {
            let secs = typing_seconds.min(10);
            let _ = client.chatstate().send_composing(&jid).await;
            tokio::time::sleep(std::time::Duration::from_secs(u64::from(secs))).await;
            let _ = client.chatstate().send_paused(&jid).await;
        }

        let res = if reply_id.is_some() || !normalized_mentions.is_empty() {
            let mut ctx = wa::ContextInfo::default();
            if let Some(ref quoted_id) = reply_id {
                ctx.stanza_id = Some(quoted_id.clone());
                if let Ok(Some(quoted)) =
                    self.store.get_message_by_id_and_chat(quoted_id, &norm_jid)
                    && !quoted.is_from_me
                {
                    ctx.participant = Some(quoted.sender);
                }
            }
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
                .map_err(|e| AppError::Gateway(format!("failed sending text: {e}")))?
        } else {
            client
                .send_text(jid, message)
                .await
                .map_err(|e| AppError::Gateway(format!("failed sending text: {e}")))?
        };

        let msg_id = res.message_id.to_string();
        self.store.upsert_message(&UpsertMessage {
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
        let _ = self.store.clear_chat_unread(&norm_jid);

        Ok(SendResult {
            success: true,
            message_id: Some(msg_id),
            recipient: norm_jid,
            message: format!("Message sent to {recipient}"),
        })
    }

    pub(super) async fn impl_send_file(
        &self,
        recipient: &str,
        media_path: &str,
        caption: Option<&str>,
    ) -> AppResult<SendResult> {
        self.impl_send_file_with_reply(recipient, media_path, caption, None)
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
        if as_document && view_once {
            return Err(AppError::Validation(
                "as_document and view_once cannot both be true".to_string(),
            ));
        }
        let client = self.active_client()?;
        let (norm_jid, jid) = self.parse_send_jid(recipient)?;
        let reply_id = reply_to_message_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let context_info = reply_id.as_ref().map(|quoted_id| {
            let mut ctx = wa::ContextInfo::default();
            ctx.stanza_id = Some(quoted_id.clone());
            if let Ok(Some(quoted)) = self.store.get_message_by_id_and_chat(quoted_id, &norm_jid)
                && !quoted.is_from_me
            {
                ctx.participant = Some(quoted.sender);
            }
            ctx
        });
        let path = Path::new(media_path);
        let bytes = tokio::fs::read(path).await.map_err(|e| {
            AppError::NotFound(format!("failed reading media file '{media_path}': {e}"))
        })?;

        let header_len = bytes.len().min(32);
        let detected = detect_media(path, &bytes[..header_len]);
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
        self.store.upsert_message(&UpsertMessage {
            id: msg_id.clone(),
            chat_jid: norm_jid.clone(),
            chat_name: None,
            sender: self.own_sender_label(),
            content: caption.unwrap_or("").to_string(),
            timestamp: Utc::now(),
            is_from_me: true,
            media_type: Some(media_info.category.as_str().to_string()),
            filename: Some(media_info.file_name.clone()),
            mime_type: Some(media_info.mime_type.clone()),
            quoted_message_id: reply_id,
            is_edited: false,
            is_deleted: false,
            is_forwarded: false,
            direct_path: Some(meta.direct_path),
            media_url: Some(meta.url),
            media_key: Some(meta.media_key),
            file_sha256: Some(meta.file_sha256),
            file_enc_sha256: Some(meta.file_enc_sha256),
            file_length: Some(meta.file_length),
            sticker_audio: None,
        })?;
        let _ = self.store.clear_chat_unread(&norm_jid);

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
        let client = self.active_client()?;
        let (norm_jid, jid) = self.parse_send_jid(recipient)?;
        let reply_id = reply_to_message_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let context_info = reply_id.as_ref().map(|quoted_id| {
            let mut ctx = wa::ContextInfo::default();
            ctx.stanza_id = Some(quoted_id.clone());
            if let Ok(Some(quoted)) = self.store.get_message_by_id_and_chat(quoted_id, &norm_jid)
                && !quoted.is_from_me
            {
                ctx.participant = Some(quoted.sender);
            }
            ctx
        });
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

        let (upload_path, cleanup_tmp) = if matches!(ext.as_deref(), Some("ogg" | "opus")) {
            (src_path.to_path_buf(), None)
        } else {
            let converted = self.convert_to_ogg_opus(src_path).await?;
            (converted.clone(), Some(converted))
        };

        let read_res = tokio::fs::read(&upload_path).await;
        if let Some(tmp) = cleanup_tmp {
            let _ = tokio::fs::remove_file(tmp).await;
        }
        let bytes = read_res?;

        let media_info = crate::domain::media::MediaInfo {
            category: MediaCategory::Audio,
            mime_type: "audio/ogg; codecs=opus".to_string(),
            file_name: sanitize_filename(
                src_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("voice.ogg"),
            ),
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
        self.store.upsert_message(&UpsertMessage {
            id: msg_id.clone(),
            chat_jid: norm_jid.clone(),
            chat_name: None,
            sender: self.own_sender_label(),
            content: String::new(),
            timestamp: Utc::now(),
            is_from_me: true,
            media_type: Some("audio".to_string()),
            filename: Some(media_info.file_name),
            mime_type: Some(media_info.mime_type),
            quoted_message_id: reply_id,
            is_edited: false,
            is_deleted: false,
            is_forwarded: false,
            direct_path: Some(meta.direct_path),
            media_url: Some(meta.url),
            media_key: Some(meta.media_key),
            file_sha256: Some(meta.file_sha256),
            file_enc_sha256: Some(meta.file_enc_sha256),
            file_length: Some(meta.file_length),
            sticker_audio: None,
        })?;
        let _ = self.store.clear_chat_unread(&norm_jid);

        Ok(SendResult {
            success: true,
            message_id: Some(msg_id),
            recipient: norm_jid,
            message: format!("Audio voice note sent to {recipient}"),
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
        let header_end = raw_bytes.len().min(32);
        let detected = detect_media(src_path, &raw_bytes[..header_end]);
        if detected.category != MediaCategory::Audio {
            return Err(AppError::Validation(format!(
                "sticker audio file '{audio_path}' must be a valid audio clip (.ogg, .opus, .mp3, .m4a, .aac, .flac, .wav)"
            )));
        }
        let (final_bytes, final_mime) =
            if detected.mime_type.starts_with("audio/ogg") || raw_bytes.starts_with(b"OggS") {
                (raw_bytes, "audio/ogg; codecs=opus".to_string())
            } else {
                match self.convert_to_ogg_opus(src_path).await {
                    Ok(converted) => {
                        let res = tokio::fs::read(&converted).await;
                        let _ = tokio::fs::remove_file(&converted).await;
                        (res?, "audio/ogg; codecs=opus".to_string())
                    }
                    Err(err) => {
                        if matches!(
                            detected.mime_type.as_str(),
                            "audio/mpeg" | "audio/mp4" | "audio/aac"
                        ) {
                            (raw_bytes, detected.mime_type)
                        } else {
                            return Err(err);
                        }
                    }
                }
            };
        if final_bytes.len() > 1_048_576 {
            return Err(AppError::Validation(format!(
                "sticker audio clip '{audio_path}' ({} bytes) exceeds 1 MiB WhatsApp audio-sticker limit",
                final_bytes.len()
            )));
        }
        Ok((final_bytes, final_mime))
    }

    pub(super) async fn impl_send_sticker(
        &self,
        recipient: &str,
        media_path: &str,
        audio_path: Option<&str>,
        reply_to_message_id: Option<&str>,
    ) -> AppResult<SendResult> {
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
        let prepared_audio = match audio_path.map(str::trim).filter(|s| !s.is_empty()) {
            Some(aud_path) => Some(self.prepare_sticker_audio(aud_path).await?),
            None => None,
        };

        let client = self.active_client()?;
        let (norm_jid, jid) = self.parse_send_jid(recipient)?;
        let reply_id = reply_to_message_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let context_info = reply_id.as_ref().map(|quoted_id| {
            let mut ctx = wa::ContextInfo::default();
            ctx.stanza_id = Some(quoted_id.clone());
            if let Ok(Some(quoted)) = self.store.get_message_by_id_and_chat(quoted_id, &norm_jid)
                && !quoted.is_from_me
            {
                ctx.participant = Some(quoted.sender);
            }
            ctx
        });
        let animated = is_animated_webp(&bytes);
        let file_name = sanitize_filename(
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("sticker.webp"),
        );

        let (meta, audio_upload_pair, stored_audio) = match prepared_audio {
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
                (stk_meta, Some((aud_meta, aud_mime)), Some(Box::new(stored)))
            }
            None => {
                let upload = client
                    .upload(bytes, MediaType::Sticker, Default::default())
                    .await
                    .map_err(|e| AppError::Gateway(format!("failed uploading sticker: {e}")))?;
                (meta_from_upload(&upload), None, None)
            }
        };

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
        let summary = if has_audio {
            "[Audio Sticker]".to_string()
        } else {
            "[Sticker]".to_string()
        };
        self.store.upsert_message(&UpsertMessage {
            id: msg_id.clone(),
            chat_jid: norm_jid.clone(),
            chat_name: None,
            sender: self.own_sender_label(),
            content: summary,
            timestamp: Utc::now(),
            is_from_me: true,
            media_type: Some("sticker".to_string()),
            filename: Some(file_name),
            mime_type: Some("image/webp".to_string()),
            quoted_message_id: reply_id,
            is_edited: false,
            is_deleted: false,
            is_forwarded: false,
            direct_path: Some(meta.direct_path),
            media_url: Some(meta.url),
            media_key: Some(meta.media_key),
            file_sha256: Some(meta.file_sha256),
            file_enc_sha256: Some(meta.file_enc_sha256),
            file_length: Some(meta.file_length),
            sticker_audio: stored_audio,
        })?;
        let _ = self.store.clear_chat_unread(&norm_jid);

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

    pub(super) async fn impl_send_poll(
        &self,
        recipient: &str,
        question: &str,
        options: &[String],
        selectable_count: u32,
    ) -> AppResult<SendResult> {
        let q = question.trim();
        if q.is_empty() {
            return Err(AppError::Validation(
                "poll question must not be empty".to_string(),
            ));
        }
        let clean_options: Vec<String> = options
            .iter()
            .map(|o| o.trim().to_string())
            .filter(|o| !o.is_empty())
            .collect();
        if clean_options.len() < 2 || clean_options.len() > 12 {
            return Err(AppError::Validation(
                "poll options must contain between 2 and 12 non-empty choices".to_string(),
            ));
        }
        let count = selectable_count.clamp(1, clean_options.len() as u32);
        let client = self.active_client()?;
        let (norm_jid, jid) = self.parse_send_jid(recipient)?;

        let created = client
            .polls()
            .create(jid, q, &clean_options, count)
            .await
            .map_err(|e| AppError::Gateway(format!("failed sending poll: {e}")))?;

        let msg_id = created.send_result().message_id.to_string();
        let _ = self.store.upsert_poll(&StoredPoll {
            message_id: msg_id.clone(),
            chat_jid: norm_jid.clone(),
            creator_jid: created.creator().to_string(),
            question: q.to_string(),
            options: clean_options.clone(),
            message_secret: created.secret().as_bytes().to_vec(),
            selectable_count: count,
            timestamp: Utc::now(),
        });
        let summary = format!("[Encuesta] {q} ({})", clean_options.join(" | "));
        self.store.upsert_message(&UpsertMessage {
            id: msg_id.clone(),
            chat_jid: norm_jid.clone(),
            chat_name: None,
            sender: self.own_sender_label(),
            content: summary,
            timestamp: Utc::now(),
            is_from_me: true,
            media_type: Some("poll".to_string()),
            filename: None,
            mime_type: None,
            quoted_message_id: None,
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
        let _ = self.store.clear_chat_unread(&norm_jid);

        Ok(SendResult {
            success: true,
            message_id: Some(msg_id),
            recipient: norm_jid,
            message: format!("Poll sent to {recipient}"),
        })
    }

    pub(super) async fn impl_send_location(
        &self,
        recipient: &str,
        latitude: f64,
        longitude: f64,
        name: Option<&str>,
        address: Option<&str>,
    ) -> AppResult<SendResult> {
        if !latitude.is_finite() || !(-90.0..=90.0).contains(&latitude) {
            return Err(AppError::Validation(
                "latitude must be a finite number between -90 and 90".to_string(),
            ));
        }
        if !longitude.is_finite() || !(-180.0..=180.0).contains(&longitude) {
            return Err(AppError::Validation(
                "longitude must be a finite number between -180 and 180".to_string(),
            ));
        }
        let client = self.active_client()?;
        let (norm_jid, jid) = self.parse_send_jid(recipient)?;

        let mut loc = wa::message::LocationMessage::default();
        loc.degrees_latitude = Some(latitude);
        loc.degrees_longitude = Some(longitude);
        loc.name = name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        loc.address = address
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let summary = format_location(&loc);
        let mut proto_msg = wa::Message::default();
        proto_msg.location_message = MessageField::some(loc);

        let res = client
            .send_message(jid, proto_msg)
            .await
            .map_err(|e| AppError::Gateway(format!("failed sending location: {e}")))?;

        let msg_id = res.message_id.to_string();
        self.store.upsert_message(&UpsertMessage {
            id: msg_id.clone(),
            chat_jid: norm_jid.clone(),
            chat_name: None,
            sender: self.own_sender_label(),
            content: summary,
            timestamp: Utc::now(),
            is_from_me: true,
            media_type: Some("location".to_string()),
            filename: None,
            mime_type: None,
            quoted_message_id: None,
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
        let _ = self.store.clear_chat_unread(&norm_jid);

        Ok(SendResult {
            success: true,
            message_id: Some(msg_id),
            recipient: norm_jid,
            message: format!("Location sent to {recipient}"),
        })
    }

    pub(super) async fn impl_send_contact(
        &self,
        recipient: &str,
        display_name: &str,
        phone_number: &str,
        organization: Option<&str>,
    ) -> AppResult<SendResult> {
        let clean_name = display_name.trim().replace(['\r', '\n'], " ");
        if clean_name.is_empty() {
            return Err(AppError::Validation(
                "contact display_name must not be empty".to_string(),
            ));
        }
        let clean_phone = phone_number.trim().replace(['\r', '\n'], "");
        let digits: String = clean_phone.chars().filter(|c| c.is_ascii_digit()).collect();
        if digits.len() < 7 {
            return Err(AppError::Validation(format!(
                "invalid contact phone_number '{phone_number}'"
            )));
        }
        let formatted_phone = if clean_phone.starts_with('+') {
            clean_phone.clone()
        } else {
            format!("+{digits}")
        };

        let esc_name = escape_vcard_value(&clean_name);
        let mut vcard = format!("BEGIN:VCARD\nVERSION:3.0\nN:;{esc_name};;;\nFN:{esc_name}\n");
        if let Some(org) = organization
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| escape_vcard_value(&s.replace(['\r', '\n'], " ")))
        {
            vcard.push_str(&format!("ORG:{org};\n"));
        }
        vcard.push_str(&format!(
            "TEL;type=CELL;type=VOICE;waid={digits}:{formatted_phone}\nEND:VCARD"
        ));

        let client = self.active_client()?;
        let (norm_jid, jid) = self.parse_send_jid(recipient)?;

        let mut contact_msg = wa::message::ContactMessage::default();
        contact_msg.display_name = Some(clean_name.clone());
        contact_msg.vcard = Some(vcard);

        let summary = format_contact_card(&contact_msg);
        let mut proto_msg = wa::Message::default();
        proto_msg.contact_message = MessageField::some(contact_msg);

        let res = client
            .send_message(jid, proto_msg)
            .await
            .map_err(|e| AppError::Gateway(format!("failed sending contact card: {e}")))?;

        let msg_id = res.message_id.to_string();
        self.store.upsert_message(&UpsertMessage {
            id: msg_id.clone(),
            chat_jid: norm_jid.clone(),
            chat_name: None,
            sender: self.own_sender_label(),
            content: summary,
            timestamp: Utc::now(),
            is_from_me: true,
            media_type: Some("contact".to_string()),
            filename: None,
            mime_type: None,
            quoted_message_id: None,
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
        let _ = self.store.clear_chat_unread(&norm_jid);

        Ok(SendResult {
            success: true,
            message_id: Some(msg_id),
            recipient: norm_jid,
            message: format!("Contact '{clean_name}' sent to {recipient}"),
        })
    }

    pub(super) async fn impl_download_media(
        &self,
        message_id: &str,
        chat_jid: &str,
        transcribe: bool,
    ) -> AppResult<DownloadResult> {
        let client = self.active_client()?;
        let norm_chat = normalize_recipient(chat_jid)?;
        let record = self
            .store
            .get_message_by_id_and_chat(message_id, &norm_chat)?
            .ok_or_else(|| {
                AppError::NotFound(format!(
                    "message '{message_id}' in chat '{norm_chat}' not found"
                ))
            })?;

        let media_type_str = record.media_type.as_deref().ok_or_else(|| {
            AppError::Validation(format!(
                "message '{message_id}' contains no downloadable media"
            ))
        })?;

        let media_type = match media_type_str {
            "image" => MediaType::Image,
            "video" => MediaType::Video,
            "audio" => MediaType::Audio,
            "sticker" => MediaType::Sticker,
            _ => MediaType::Document,
        };

        let direct_path = record.direct_path.as_deref().ok_or_else(|| {
            AppError::NotFound("stored message is missing CDN direct_path".to_string())
        })?;
        let media_key = record
            .media_key
            .as_deref()
            .ok_or_else(|| AppError::NotFound("stored message is missing media_key".to_string()))?;
        let file_sha256 = record.file_sha256.as_deref().ok_or_else(|| {
            AppError::NotFound("stored message is missing file_sha256".to_string())
        })?;
        let file_enc_sha256 = record.file_enc_sha256.as_deref().ok_or_else(|| {
            AppError::NotFound("stored message is missing file_enc_sha256".to_string())
        })?;
        let file_length = record.file_length.unwrap_or(0);
        if let Some(max_mb) = self.config.max_media_mb.filter(|&mb| mb > 0) {
            let max_bytes = max_mb.saturating_mul(1024 * 1024);
            if file_length > max_bytes {
                return Err(AppError::Validation(format!(
                    "media attachment size ({file_length} bytes) exceeds configured --max-media-mb ({max_mb} MiB)"
                )));
            }
        }

        let params = DownloadParams::encrypted(
            direct_path,
            media_key,
            file_sha256,
            file_enc_sha256,
            file_length,
            media_type,
        )
        .map_err(|e| AppError::Gateway(format!("invalid stored download params: {e}")))?;

        let safe_chat = sanitize_filename(&norm_chat.replace('@', "_"));
        let safe_id = sanitize_filename(message_id);
        let safe_file = download_filename(
            record.filename.as_deref(),
            record.mime_type.as_deref(),
            media_type_str,
        );
        let target_dir = self.config.media_dir().join(safe_chat);
        crate::domain::security::enforce_private_dir(&target_dir)?;
        let target_path = target_dir.join(format!("{safe_id}_{safe_file}"));

        let file = std::fs::File::create(&target_path)?;
        let initial_dl = client
            .download_to_writer(&params, file, self.download_limits())
            .await;

        let mut recovered = false;
        if let Err(initial_err) = initial_dl {
            warn!(%initial_err, "direct CDN download failed; trying media reupload");
            if let Err(reup_err) = self
                .try_recover_and_download(&client, &record, &norm_chat, media_type, &target_path)
                .await
            {
                let _ = std::fs::remove_file(&target_path);
                return Err(AppError::Gateway(format!(
                    "download failed ({initial_err}); media reupload also failed ({reup_err})"
                )));
            }
            recovered = true;
        }
        let _ = enforce_private_file(&target_path);

        let mut transcript = None;
        let mut audio_file_path = None;
        let mut audio_mime_type = None;
        let mut extra_note = if recovered {
            " (recovered via media reupload)"
        } else {
            ""
        }
        .to_string();

        if media_type_str == "sticker"
            && let Some(ref sa) = record.sticker_audio
            && let (Some(a_dp), Some(a_mk), Some(a_sha), Some(a_enc)) = (
                sa.direct_path.as_deref(),
                sa.media_key.as_deref(),
                sa.file_sha256.as_deref(),
                sa.file_enc_sha256.as_deref(),
            )
        {
            let a_len = sa.file_length.unwrap_or(0);
            if let Some(max_mb) = self.config.max_media_mb.filter(|&mb| mb > 0) {
                let max_bytes = max_mb.saturating_mul(1024 * 1024);
                if a_len > max_bytes {
                    return Err(AppError::Validation(format!(
                        "sticker audio attachment size ({a_len} bytes) exceeds configured --max-media-mb ({max_mb} MiB)"
                    )));
                }
            }
            let a_params =
                DownloadParams::encrypted(a_dp, a_mk, a_sha, a_enc, a_len, MediaType::Audio)
                    .map_err(|e| {
                        AppError::Gateway(format!(
                            "invalid stored sticker audio download params: {e}"
                        ))
                    })?;
            let a_ext = extension_for_mime(sa.mime_type.as_deref(), "audio");
            let a_target = target_dir.join(format!("{safe_id}_sticker_audio.{a_ext}"));
            let a_file = std::fs::File::create(&a_target)?;
            match client
                .download_to_writer(&a_params, a_file, self.download_limits())
                .await
            {
                Ok(_) => {
                    let _ = enforce_private_file(&a_target);
                    if transcribe {
                        match transcribe_audio_local(&self.config.store_dir, &a_target).await {
                            Some(txt) => transcript = Some(txt),
                            None => extra_note
                                .push_str("; whisper CLI not installed, transcription skipped"),
                        }
                    }
                    audio_file_path = Some(a_target.to_string_lossy().to_string());
                    audio_mime_type = Some(
                        sa.mime_type
                            .clone()
                            .unwrap_or_else(|| "audio/ogg; codecs=opus".to_string()),
                    );
                    extra_note.push_str(" (with companion sticker audio)");
                }
                Err(aud_err) => {
                    let _ = std::fs::remove_file(&a_target);
                    warn!(%aud_err, "companion sticker audio CDN download failed");
                    extra_note.push_str("; companion sticker audio download failed");
                }
            }
        } else if transcribe && media_type_str == "audio" {
            match transcribe_audio_local(&self.config.store_dir, &target_path).await {
                Some(txt) => transcript = Some(txt),
                None => extra_note.push_str("; whisper CLI not installed, transcription skipped"),
            }
        }

        let path_str = target_path.to_string_lossy().to_string();
        Ok(DownloadResult {
            success: true,
            message: format!("Downloaded {media_type_str} media{extra_note}"),
            file_path: Some(path_str),
            mime_type: record.mime_type,
            audio_file_path,
            audio_mime_type,
            transcript,
        })
    }

    pub(super) async fn impl_react_message(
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

    pub(super) async fn impl_edit_message(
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

    pub(super) async fn impl_delete_message(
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

    pub(super) async fn impl_forward_message(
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
        self.store.upsert_message(&UpsertMessage {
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
        let _ = self.store.clear_chat_unread(&norm_target);

        Ok(SendResult {
            success: true,
            message_id: Some(new_id),
            recipient: norm_target,
            message: format!("Forwarded message {message_id} to {target_recipient}"),
        })
    }

    pub(super) async fn impl_mark_read(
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

        let _ = self.store.clear_chat_unread(chat_jid);

        Ok(ActionResult {
            success: true,
            message: format!("Marked {} message(s) as read", message_ids.len()),
            id: None,
        })
    }

    pub(super) async fn impl_fetch_history(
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

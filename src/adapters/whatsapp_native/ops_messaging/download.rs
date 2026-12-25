//! Atomic `0600` media downloads, reupload recovery, companion sticker audio, and transcription.

use std::path::Path;

use tracing::warn;
use whatsapp_rust::download::DownloadParams;
use whatsapp_rust::prelude::Client;
use whatsapp_rust::wacore::download::MediaType;

use crate::adapters::whatsapp_native::NativeWhatsAppAdapter;
use crate::adapters::whatsapp_native::media_ops::transcribe_audio_local;
use crate::domain::jid::normalize_recipient;
use crate::domain::media::{download_filename, extension_for_mime, sanitize_filename};
use crate::domain::models::{DownloadResult, MessageRecord, StickerAudioMeta};
use crate::error::{AppError, AppResult};

impl NativeWhatsAppAdapter {
    pub(in crate::adapters::whatsapp_native) async fn impl_download_media(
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
        let (media_type_str, media_type, file_length) =
            self.validate_download_record(message_id, &record)?;
        let params = build_primary_download_params(&record, media_type, file_length)?;

        let safe_chat = sanitize_filename(&norm_chat.replace('@', "_"));
        let safe_id = sanitize_filename(message_id);
        let safe_file = download_filename(
            record.filename.as_deref(),
            record.mime_type.as_deref(),
            &media_type_str,
        );
        let target_dir = self.config.media_dir().join(safe_chat);
        crate::domain::security::enforce_private_dir(&target_dir)?;
        let target_path = target_dir.join(format!("{safe_id}_{safe_file}"));

        let recovered = self
            .download_with_recovery(
                &client,
                &params,
                &record,
                &norm_chat,
                media_type,
                &target_path,
            )
            .await?;

        let mut extra_note = if recovered {
            " (recovered via media reupload)".to_string()
        } else {
            String::new()
        };
        let (audio_file_path, audio_mime_type, transcript) = self
            .handle_post_download_audio(
                &client,
                &record,
                &media_type_str,
                &target_dir,
                &safe_id,
                &target_path,
                transcribe,
                &mut extra_note,
            )
            .await?;

        Ok(DownloadResult {
            success: true,
            message: format!("Downloaded {media_type_str} media{extra_note}"),
            file_path: Some(target_path.to_string_lossy().to_string()),
            mime_type: record.mime_type,
            audio_file_path,
            audio_mime_type,
            transcript,
        })
    }

    fn validate_download_record(
        &self,
        message_id: &str,
        record: &MessageRecord,
    ) -> AppResult<(String, MediaType, u64)> {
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
        let file_length = record.file_length.unwrap_or(0);
        self.enforce_download_size_limit(file_length, "media attachment")?;
        Ok((media_type_str.to_string(), media_type, file_length))
    }

    fn enforce_download_size_limit(&self, file_length: u64, label: &str) -> AppResult<()> {
        if let Some(max_mb) = self.config.max_media_mb.filter(|&mb| mb > 0) {
            let max_bytes = max_mb.saturating_mul(1024 * 1024);
            if file_length > max_bytes {
                return Err(AppError::Validation(format!(
                    "{label} size ({file_length} bytes) exceeds configured --max-media-mb ({max_mb} MiB)"
                )));
            }
        }
        Ok(())
    }

    async fn download_with_recovery(
        &self,
        client: &Client,
        params: &DownloadParams,
        record: &MessageRecord,
        norm_chat: &str,
        media_type: MediaType,
        target_path: &Path,
    ) -> AppResult<bool> {
        let initial_dl = self
            .download_params_to_path_atomic(client, params, target_path, "failed downloading media")
            .await;
        if let Err(initial_err) = initial_dl {
            warn!(%initial_err, "direct CDN download failed; trying media reupload");
            if let Err(reup_err) = self
                .try_recover_and_download(client, record, norm_chat, media_type, target_path)
                .await
            {
                return Err(AppError::Gateway(format!(
                    "download failed ({initial_err}); media reupload also failed ({reup_err})"
                )));
            }
            return Ok(true);
        }
        Ok(false)
    }

    #[allow(clippy::too_many_arguments)]
    async fn handle_post_download_audio(
        &self,
        client: &Client,
        record: &MessageRecord,
        media_type_str: &str,
        target_dir: &Path,
        safe_id: &str,
        target_path: &Path,
        transcribe: bool,
        extra_note: &mut String,
    ) -> AppResult<(Option<String>, Option<String>, Option<String>)> {
        if media_type_str == "sticker"
            && let Some(ref sa) = record.sticker_audio
        {
            return self
                .download_companion_sticker_audio(
                    client, sa, target_dir, safe_id, transcribe, extra_note,
                )
                .await;
        }
        let transcript = if transcribe && media_type_str == "audio" {
            self.maybe_transcribe(target_path, extra_note).await
        } else {
            None
        };
        Ok((None, None, transcript))
    }

    async fn download_companion_sticker_audio(
        &self,
        client: &Client,
        sa: &StickerAudioMeta,
        target_dir: &Path,
        safe_id: &str,
        transcribe: bool,
        extra_note: &mut String,
    ) -> AppResult<(Option<String>, Option<String>, Option<String>)> {
        let Some((a_dp, a_mk, a_sha, a_enc)) = (
            sa.direct_path.as_deref(),
            sa.media_key.as_deref(),
            sa.file_sha256.as_deref(),
            sa.file_enc_sha256.as_deref(),
        )
            .into_option()
        else {
            return Ok((None, None, None));
        };
        let a_len = sa.file_length.unwrap_or(0);
        self.enforce_download_size_limit(a_len, "sticker audio attachment")?;
        let a_params = DownloadParams::encrypted(a_dp, a_mk, a_sha, a_enc, a_len, MediaType::Audio)
            .map_err(|e| {
                AppError::Gateway(format!("invalid stored sticker audio download params: {e}"))
            })?;
        let a_ext = extension_for_mime(sa.mime_type.as_deref(), "audio");
        let a_target = target_dir.join(format!("{safe_id}_sticker_audio.{a_ext}"));
        match self
            .download_params_to_path_atomic(
                client,
                &a_params,
                &a_target,
                "failed downloading companion sticker audio",
            )
            .await
        {
            Ok(()) => {
                let transcript = if transcribe {
                    self.maybe_transcribe(&a_target, extra_note).await
                } else {
                    None
                };
                extra_note.push_str(" (with companion sticker audio)");
                let mime = sa
                    .mime_type
                    .clone()
                    .unwrap_or_else(|| "audio/ogg; codecs=opus".to_string());
                Ok((
                    Some(a_target.to_string_lossy().to_string()),
                    Some(mime),
                    transcript,
                ))
            }
            Err(aud_err) => {
                warn!(%aud_err, "companion sticker audio CDN download failed");
                extra_note.push_str("; companion sticker audio download failed");
                Ok((None, None, None))
            }
        }
    }

    async fn maybe_transcribe(&self, audio_path: &Path, extra_note: &mut String) -> Option<String> {
        match transcribe_audio_local(&self.config.store_dir, audio_path).await {
            Some(txt) => Some(txt),
            None => {
                extra_note.push_str("; whisper CLI not installed, transcription skipped");
                None
            }
        }
    }
}

fn build_primary_download_params(
    record: &MessageRecord,
    media_type: MediaType,
    file_length: u64,
) -> AppResult<DownloadParams> {
    let direct_path = record.direct_path.as_deref().ok_or_else(|| {
        AppError::NotFound("stored message is missing CDN direct_path".to_string())
    })?;
    let media_key = record
        .media_key
        .as_deref()
        .ok_or_else(|| AppError::NotFound("stored message is missing media_key".to_string()))?;
    let file_sha256 = record
        .file_sha256
        .as_deref()
        .ok_or_else(|| AppError::NotFound("stored message is missing file_sha256".to_string()))?;
    let file_enc_sha256 = record.file_enc_sha256.as_deref().ok_or_else(|| {
        AppError::NotFound("stored message is missing file_enc_sha256".to_string())
    })?;
    DownloadParams::encrypted(
        direct_path,
        media_key,
        file_sha256,
        file_enc_sha256,
        file_length,
        media_type,
    )
    .map_err(|e| AppError::Gateway(format!("invalid stored download params: {e}")))
}

trait TupleOptionExt<A, B, C, D> {
    fn into_option(self) -> Option<(A, B, C, D)>;
}

impl<A, B, C, D> TupleOptionExt<A, B, C, D> for (Option<A>, Option<B>, Option<C>, Option<D>) {
    fn into_option(self) -> Option<(A, B, C, D)> {
        match self {
            (Some(a), Some(b), Some(c), Some(d)) => Some((a, b, c, d)),
            _ => None,
        }
    }
}

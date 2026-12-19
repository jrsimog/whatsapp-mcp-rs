use std::path::{Path, PathBuf};
use std::str::FromStr;

use tokio::process::Command;
use uuid::Uuid;
use whatsapp_rust::download::{DownloadLimits, DownloadParams};
use whatsapp_rust::features::{MediaRetryResult, MediaReuploadRequest};
use whatsapp_rust::prelude::{Client, Jid, MessageId, MessageRef};
use whatsapp_rust::protobuf::MessageField;
use whatsapp_rust::wacore::download::MediaType;
use whatsapp_rust::waproto::whatsapp as wa;

use super::NativeWhatsAppAdapter;
use crate::domain::media::UploadedMediaMeta;
use crate::domain::models::MessageRecord;
use crate::domain::security::enforce_private_file;
use crate::error::{AppError, AppResult};

impl NativeWhatsAppAdapter {
    pub(super) async fn convert_to_ogg_opus(&self, input_path: &Path) -> AppResult<PathBuf> {
        let tmp_root = ensure_private_tmp_dir(&self.config.store_dir)?;
        let tmp_path = tmp_root.join(format!("wa_voice_{}.ogg", Uuid::new_v4()));

        let output = match Command::new("ffmpeg")
            .arg("-y")
            .arg("-i")
            .arg(input_path)
            .arg("-c:a")
            .arg("libopus")
            .arg("-b:a")
            .arg("32k")
            .arg("-ac")
            .arg("1")
            .arg(&tmp_path)
            .output()
            .await
        {
            Ok(out) => out,
            Err(e) => {
                let _ = tokio::fs::remove_file(&tmp_path).await;
                return Err(AppError::Gateway(format!(
                    "failed invoking ffmpeg for voice conversion (is ffmpeg installed?): {e}"
                )));
            }
        };

        if !output.status.success() {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(AppError::Gateway(format!(
                "ffmpeg failed converting audio to Ogg Opus: {stderr}"
            )));
        }

        let _ = enforce_private_file(&tmp_path);
        Ok(tmp_path)
    }

    pub(super) async fn try_recover_and_download(
        &self,
        client: &Client,
        record: &MessageRecord,
        norm_chat: &str,
        media_type: MediaType,
        target_path: &Path,
    ) -> AppResult<()> {
        let media_key = record
            .media_key
            .as_deref()
            .ok_or_else(|| AppError::NotFound("stored message is missing media_key".to_string()))?;
        let file_sha256 = record.file_sha256.as_deref().ok_or_else(|| {
            AppError::NotFound("stored message is missing file_sha256".to_string())
        })?;
        let key_arr: &[u8; 32] = media_key
            .try_into()
            .map_err(|_| AppError::Gateway("stored media_key is not 32 bytes".to_string()))?;

        let chat_jid = Jid::from_str(norm_chat)
            .map_err(|e| AppError::Validation(format!("invalid chat JID '{norm_chat}': {e}")))?;
        let msg_id = MessageId::new(&record.id)
            .map_err(|e| AppError::Validation(format!("invalid message id: {e}")))?;

        let sender_jid = if record.is_from_me {
            None
        } else {
            Jid::from_str(&record.sender).ok()
        };

        let msg_ref = MessageRef::new(&chat_jid, msg_id, sender_jid.as_ref(), record.is_from_me)
            .map_err(|e| AppError::Gateway(format!("cannot construct reupload MessageRef: {e}")))?;

        let retry = client
            .media_reupload()
            .request(&MediaReuploadRequest {
                target: msg_ref,
                media_key: key_arr,
            })
            .await
            .map_err(|e| AppError::Gateway(format!("media reupload request failed: {e}")))?;

        let new_direct_path = match retry {
            MediaRetryResult::Success { direct_path, .. } => direct_path,
            other => {
                return Err(AppError::Gateway(format!(
                    "media reupload did not succeed: {other:?}"
                )));
            }
        };

        let params = DownloadParams::reupload(
            new_direct_path,
            media_key,
            file_sha256,
            record.file_length.unwrap_or(0),
            media_type,
        )
        .map_err(|e| AppError::Gateway(format!("invalid reupload download params: {e}")))?;

        let file = std::fs::File::create(target_path)?;
        let _file = client
            .download_to_writer(&params, file, DownloadLimits::default())
            .await
            .map_err(|e| AppError::Gateway(format!("failed downloading reuploaded media: {e}")))?;

        Ok(())
    }
}

pub(super) fn build_forward_protobuf(record: &MessageRecord) -> AppResult<wa::Message> {
    if record.is_deleted {
        return Err(AppError::Validation(
            "cannot forward a deleted message".to_string(),
        ));
    }
    let mut ctx = wa::ContextInfo::default();
    ctx.is_forwarded = Some(true);
    ctx.forwarding_score = Some(1);

    let mut msg = wa::Message::default();
    if let Some(ref media_type) = record.media_type
        && let (Some(url), Some(dp), Some(mk), Some(sha), Some(enc_sha)) = (
            record.media_url.as_ref(),
            record.direct_path.as_ref(),
            record.media_key.as_ref(),
            record.file_sha256.as_ref(),
            record.file_enc_sha256.as_ref(),
        )
    {
        let mime = record
            .mime_type
            .clone()
            .unwrap_or_else(|| "application/octet-stream".to_string());
        let caption = (!record.content.is_empty()).then(|| record.content.clone());
        match media_type.as_str() {
            "image" => {
                let mut img = wa::message::ImageMessage::default();
                img.url = Some(url.clone());
                img.direct_path = Some(dp.clone());
                img.media_key = Some(mk.clone());
                img.file_sha256 = Some(sha.clone());
                img.file_enc_sha256 = Some(enc_sha.clone());
                img.file_length = record.file_length;
                img.mimetype = Some(mime);
                img.caption = caption;
                img.context_info = MessageField::some(ctx);
                msg.image_message = MessageField::some(img);
                return Ok(msg);
            }
            "video" => {
                let mut vid = wa::message::VideoMessage::default();
                vid.url = Some(url.clone());
                vid.direct_path = Some(dp.clone());
                vid.media_key = Some(mk.clone());
                vid.file_sha256 = Some(sha.clone());
                vid.file_enc_sha256 = Some(enc_sha.clone());
                vid.file_length = record.file_length;
                vid.mimetype = Some(mime);
                vid.caption = caption;
                vid.context_info = MessageField::some(ctx);
                msg.video_message = MessageField::some(vid);
                return Ok(msg);
            }
            "audio" => {
                let mut aud = wa::message::AudioMessage::default();
                aud.url = Some(url.clone());
                aud.direct_path = Some(dp.clone());
                aud.media_key = Some(mk.clone());
                aud.file_sha256 = Some(sha.clone());
                aud.file_enc_sha256 = Some(enc_sha.clone());
                aud.file_length = record.file_length;
                aud.mimetype = Some(mime);
                aud.context_info = MessageField::some(ctx);
                msg.audio_message = MessageField::some(aud);
                return Ok(msg);
            }
            "sticker" => {
                let mut stk = wa::message::StickerMessage::default();
                stk.url = Some(url.clone());
                stk.direct_path = Some(dp.clone());
                stk.media_key = Some(mk.clone());
                stk.file_sha256 = Some(sha.clone());
                stk.file_enc_sha256 = Some(enc_sha.clone());
                stk.file_length = record.file_length;
                stk.mimetype = Some(mime);
                stk.context_info = MessageField::some(ctx);
                msg.sticker_message = MessageField::some(stk);
                return Ok(msg);
            }
            _ => {
                let fname = record
                    .filename
                    .clone()
                    .unwrap_or_else(|| "file".to_string());
                let mut doc = wa::message::DocumentMessage::default();
                doc.url = Some(url.clone());
                doc.direct_path = Some(dp.clone());
                doc.media_key = Some(mk.clone());
                doc.file_sha256 = Some(sha.clone());
                doc.file_enc_sha256 = Some(enc_sha.clone());
                doc.file_length = record.file_length;
                doc.mimetype = Some(mime);
                doc.file_name = Some(fname.clone());
                doc.title = Some(fname);
                doc.caption = caption;
                doc.context_info = MessageField::some(ctx);
                msg.document_message = MessageField::some(doc);
                return Ok(msg);
            }
        }
    }

    if record.content.trim().is_empty() {
        return Err(AppError::Validation(
            "source message has neither text nor forwardable CDN media".to_string(),
        ));
    }
    let mut ext = wa::message::ExtendedTextMessage::default();
    ext.text = Some(record.content.clone());
    ext.context_info = MessageField::some(ctx);
    msg.extended_text_message = MessageField::some(ext);
    Ok(msg)
}

pub(super) fn ensure_private_tmp_dir(store_dir: &Path) -> AppResult<PathBuf> {
    let tmp_root = store_dir.join(".tmp");
    crate::domain::security::enforce_private_dir(&tmp_root)?;
    Ok(tmp_root)
}

pub(super) async fn transcribe_audio_local(store_dir: &Path, audio_path: &Path) -> Option<String> {
    let tmp_root = ensure_private_tmp_dir(store_dir).ok()?;
    let out_dir = tmp_root.join(format!("whisper_{}", Uuid::new_v4()));
    if crate::domain::security::enforce_private_dir(&out_dir).is_err() {
        return None;
    }

    let text = async {
        let output = Command::new("whisper")
            .arg(audio_path)
            .args(["--model", "base", "--output_format", "txt", "--output_dir"])
            .arg(&out_dir)
            .output()
            .await
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let stem = audio_path.file_stem()?.to_string_lossy().to_string();
        let txt_path = out_dir.join(format!("{stem}.txt"));
        tokio::fs::read_to_string(&txt_path)
            .await
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }
    .await;

    let _ = std::fs::remove_dir_all(&out_dir);
    text
}

pub(super) fn meta_from_upload(
    upload: &whatsapp_rust::upload::UploadResponse,
) -> UploadedMediaMeta {
    UploadedMediaMeta {
        url: upload.url.clone(),
        direct_path: upload.direct_path.clone(),
        media_key: upload.media_key.to_vec(),
        file_sha256: upload.file_sha256.to_vec(),
        file_enc_sha256: upload.file_enc_sha256.to_vec(),
        file_length: upload.file_length,
        media_key_timestamp: upload.media_key_timestamp,
        streaming_sidecar: upload.streaming_sidecar.clone(),
    }
}

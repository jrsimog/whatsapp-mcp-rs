//! Media conversion, atomic private file downloads, reupload recovery, and local transcription.

mod forward;

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::str::FromStr;
use std::time::Duration;

use tokio::process::Command;
use tokio::time::timeout;
use tracing::warn;
use uuid::Uuid;
use whatsapp_rust::download::DownloadParams;
use whatsapp_rust::features::{MediaRetryResult, MediaReuploadRequest};
use whatsapp_rust::prelude::{Client, Jid, MessageId, MessageRef};
use whatsapp_rust::wacore::download::MediaType;

use super::NativeWhatsAppAdapter;
use crate::domain::media::UploadedMediaMeta;
use crate::domain::models::MessageRecord;
use crate::domain::security::enforce_private_file;
use crate::error::{AppError, AppResult};

pub(super) use forward::build_forward_protobuf;

const FFMPEG_CONVERT_TIMEOUT: Duration = Duration::from_secs(30);
const WHISPER_TRANSCRIBE_TIMEOUT: Duration = Duration::from_secs(45);

/// Removes a temporary file on drop unless explicitly disarmed after a successful move or handoff.
pub(super) struct TempMediaFileGuard {
    path: PathBuf,
    armed: bool,
}

impl TempMediaFileGuard {
    pub(super) fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempMediaFileGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Err(err) = std::fs::remove_file(&self.path)
            && err.kind() != ErrorKind::NotFound
        {
            warn!(path = %self.path.display(), %err, "failed removing temporary media file");
        }
    }
}

struct TempMediaDirGuard(PathBuf);

impl Drop for TempMediaDirGuard {
    fn drop(&mut self) {
        if let Err(err) = std::fs::remove_dir_all(&self.0)
            && err.kind() != ErrorKind::NotFound
        {
            warn!(path = %self.0.display(), %err, "failed removing temporary media directory");
        }
    }
}

/// Creates a uniquely named `0600` temporary file inside `target_dir` for atomic rename writes.
pub(super) fn create_private_temp_file(
    target_dir: &Path,
    prefix: &str,
) -> AppResult<(std::fs::File, TempMediaFileGuard)> {
    let tmp_path = target_dir.join(format!(".{prefix}.{}.tmp", Uuid::new_v4()));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts.open(&tmp_path)?;
    Ok((file, TempMediaFileGuard::new(tmp_path)))
}

/// Flushes, verifies `0600` permissions, and atomically renames a temporary media file into place.
fn finalize_atomic_temp_file(
    sync_handle: std::fs::File,
    guard: &mut TempMediaFileGuard,
    target_path: &Path,
) -> AppResult<()> {
    sync_handle.sync_all()?;
    drop(sync_handle);
    enforce_private_file(guard.path())?;
    std::fs::rename(guard.path(), target_path)?;
    guard.disarm();
    enforce_private_file(target_path)
}

impl NativeWhatsAppAdapter {
    /// Streams encrypted media into a same-directory `0600` temp file and atomically renames it.
    pub(super) async fn download_params_to_path_atomic(
        &self,
        client: &Client,
        params: &DownloadParams,
        target_path: &Path,
        err_context: &str,
    ) -> AppResult<()> {
        let target_dir = target_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let (file, mut guard) = create_private_temp_file(target_dir, "wa_dl")?;
        let sync_handle = file.try_clone()?;
        let writer = client
            .download_to_writer(params, file, self.download_limits())
            .await
            .map_err(|e| AppError::Gateway(format!("{err_context}: {e}")))?;
        drop(writer);
        finalize_atomic_temp_file(sync_handle, &mut guard, target_path)
    }

    pub(super) async fn convert_to_ogg_opus(
        &self,
        input_path: &Path,
    ) -> AppResult<TempMediaFileGuard> {
        let tmp_root = ensure_private_tmp_dir(&self.config.store_dir)?;
        let tmp_path = tmp_root.join(format!("wa_voice_{}.ogg", Uuid::new_v4()));
        let guard = TempMediaFileGuard::new(tmp_path.clone());

        let mut cmd = Command::new("ffmpeg");
        cmd.arg("-nostdin")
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
            .stdin(Stdio::null())
            .kill_on_drop(true);

        let output = match timeout(FFMPEG_CONVERT_TIMEOUT, cmd.output()).await {
            Ok(Ok(out)) => out,
            Ok(Err(e)) => {
                return Err(AppError::Gateway(format!(
                    "failed invoking ffmpeg for voice conversion (is ffmpeg installed?): {e}"
                )));
            }
            Err(_) => {
                return Err(AppError::Gateway(format!(
                    "ffmpeg timed out after {}s while converting audio to Ogg Opus",
                    FFMPEG_CONVERT_TIMEOUT.as_secs()
                )));
            }
        };

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(AppError::Gateway(format!(
                "ffmpeg failed converting audio to Ogg Opus: {stderr}"
            )));
        }

        enforce_private_file(&tmp_path)?;
        Ok(guard)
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

        self.download_params_to_path_atomic(
            client,
            &params,
            target_path,
            "failed downloading reuploaded media",
        )
        .await
    }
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
    let _out_guard = TempMediaDirGuard(out_dir.clone());

    let mut cmd = Command::new("whisper");
    cmd.arg(audio_path)
        .args(["--model", "base", "--output_format", "txt", "--output_dir"])
        .arg(&out_dir)
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let output = timeout(WHISPER_TRANSCRIBE_TIMEOUT, cmd.output())
        .await
        .ok()?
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

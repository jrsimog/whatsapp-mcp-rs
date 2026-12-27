use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine;
use tokio::process::Command;
use tokio::time::timeout;
use uuid::Uuid;

use super::{InlineAudioAsset, InlineVisualAsset};
use crate::domain::doc_extract::{MAX_EXTRACTED_TEXT_BYTES, detect_rich_doc_format};
use crate::error::{AppError, AppResult};

const MAX_INLINE_MEDIA_BYTES: u64 = 5 * 1024 * 1024;
pub(super) const SUBPROCESS_TIMEOUT: Duration = Duration::from_secs(20);
const TRANSCRIBE_TIMEOUT: Duration = Duration::from_secs(45);

pub(super) async fn read_inline_image(path: &Path, mime: &str) -> AppResult<InlineVisualAsset> {
    let meta = tokio::fs::metadata(path).await?;
    if meta.len() > MAX_INLINE_MEDIA_BYTES {
        return Err(AppError::Validation(format!(
            "image exceeds inline 5 MiB limit ({} bytes)",
            meta.len()
        )));
    }
    let bytes = tokio::fs::read(path).await?;
    Ok(InlineVisualAsset {
        label: path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("image")
            .to_string(),
        mime_type: mime.to_string(),
        base64_data: base64::engine::general_purpose::STANDARD.encode(bytes),
    })
}

pub(super) async fn read_inline_audio(path: &Path, mime: &str) -> AppResult<InlineAudioAsset> {
    let meta = tokio::fs::metadata(path).await?;
    if meta.len() > MAX_INLINE_MEDIA_BYTES {
        return Err(AppError::Validation(format!(
            "audio exceeds inline 5 MiB limit ({} bytes)",
            meta.len()
        )));
    }
    let bytes = tokio::fs::read(path).await?;
    let clean_mime = mime.split(';').next().unwrap_or("audio/ogg").trim();
    Ok(InlineAudioAsset {
        mime_type: clean_mime.to_string(),
        base64_data: base64::engine::general_purpose::STANDARD.encode(bytes),
    })
}

pub(super) async fn probe_media_metadata(path: &Path) -> Option<serde_json::Value> {
    let out = timeout(
        SUBPROCESS_TIMEOUT,
        Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "format=duration,size,bit_rate,format_name:stream=codec_type,codec_name,width,height,sample_rate,channels",
                "-of",
                "json",
                "--",
            ])
            .arg(path)
            .kill_on_drop(true)
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    if !out.status.success() {
        return None;
    }
    serde_json::from_slice(&out.stdout).ok()
}

pub(super) async fn extract_video_keyframes(
    store_dir: &Path,
    video_path: &Path,
    max_frames: u32,
) -> AppResult<Vec<InlineVisualAsset>> {
    let mut tmp = TempSubdir::create(store_dir, "vidframes").await?;
    let out_pattern = tmp.dir.join("frame_%02d.jpg");
    let frames_str = max_frames.to_string();
    let res = timeout(
        SUBPROCESS_TIMEOUT,
        Command::new("ffmpeg")
            .args(["-nostdin", "-v", "error", "-i"])
            .arg(video_path)
            .args([
                "-vf",
                "thumbnail,scale='min(1024,iw)':-2",
                "-frames:v",
                &frames_str,
                "-q:v",
                "5",
                "-y",
            ])
            .arg(&out_pattern)
            .kill_on_drop(true)
            .output(),
    )
    .await;

    let frames = match res {
        Ok(Ok(out)) if out.status.success() => {
            collect_dir_images(&tmp.dir, "image/jpeg", max_frames as usize).await
        }
        Ok(Ok(out)) => Err(AppError::Gateway(format!(
            "ffmpeg exited with status {}",
            out.status
        ))),
        Ok(Err(e)) => Err(AppError::Gateway(format!(
            "ffmpeg keyframe extraction failed: {e}"
        ))),
        Err(_) => Err(AppError::Gateway(
            "ffmpeg keyframe extraction timed out".to_string(),
        )),
    };
    tmp.cleanup().await;
    frames
}

pub(super) struct TempAudioFile {
    dir: TempSubdir,
    pub path: PathBuf,
}

impl TempAudioFile {
    pub(super) async fn cleanup(&mut self) {
        self.dir.cleanup().await;
    }
}

pub(super) async fn extract_video_audio_track(
    store_dir: &Path,
    video_path: &Path,
) -> AppResult<TempAudioFile> {
    let mut tmp = TempSubdir::create(store_dir, "vidaudio").await?;
    let out_path = tmp.dir.join("track.ogg");
    let res = timeout(
        SUBPROCESS_TIMEOUT,
        Command::new("ffmpeg")
            .args(["-nostdin", "-v", "error", "-i"])
            .arg(video_path)
            .args([
                "-vn", "-ac", "1", "-ar", "16000", "-c:a", "libopus", "-b:a", "24k", "-y",
            ])
            .arg(&out_path)
            .kill_on_drop(true)
            .output(),
    )
    .await;

    let ok = match res {
        Ok(Ok(out)) => {
            out.status.success() && tokio::fs::try_exists(&out_path).await.unwrap_or(false)
        }
        Ok(Err(e)) => {
            tmp.cleanup().await;
            return Err(AppError::Gateway(format!(
                "ffmpeg audio extraction failed: {e}"
            )));
        }
        Err(_) => {
            tmp.cleanup().await;
            return Err(AppError::Gateway(
                "ffmpeg audio extraction timed out".to_string(),
            ));
        }
    };
    if !ok {
        tmp.cleanup().await;
        return Err(AppError::Gateway(
            "video has no extractable audio track".to_string(),
        ));
    }
    Ok(TempAudioFile {
        dir: tmp,
        path: out_path,
    })
}

pub(super) async fn transcribe_audio_bounded(
    store_dir: &Path,
    audio_path: &Path,
) -> Option<String> {
    let mut tmp = TempSubdir::create(store_dir, "whisper").await.ok()?;
    let res = timeout(
        TRANSCRIBE_TIMEOUT,
        Command::new("whisper")
            .arg(audio_path)
            .args(["--model", "base", "--output_format", "txt", "--output_dir"])
            .arg(&tmp.dir)
            .kill_on_drop(true)
            .output(),
    )
    .await;

    let text = match res {
        Ok(Ok(out)) if out.status.success() => {
            if let Some(stem) = audio_path.file_stem() {
                let txt_path = tmp.dir.join(format!("{}.txt", stem.to_string_lossy()));
                read_trimmed_transcript(&txt_path).await
            } else {
                None
            }
        }
        _ => None,
    };
    tmp.cleanup().await;
    text
}

async fn read_trimmed_transcript(txt_path: &Path) -> Option<String> {
    let mut text = tokio::fs::read_to_string(txt_path)
        .await
        .ok()?
        .trim()
        .to_string();
    if text.is_empty() {
        return None;
    }
    if text.len() > MAX_EXTRACTED_TEXT_BYTES {
        let mut end = MAX_EXTRACTED_TEXT_BYTES;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    Some(text)
}

pub(super) async fn collect_dir_images(
    dir: &Path,
    mime: &str,
    max_items: usize,
) -> AppResult<Vec<InlineVisualAsset>> {
    let mut rd = tokio::fs::read_dir(dir).await?;
    let mut entries = Vec::new();
    while let Some(entry) = rd.next_entry().await? {
        let path = entry.path();
        if let Ok(ft) = entry.file_type().await
            && ft.is_file()
        {
            entries.push(path);
        }
    }
    entries.sort();
    let mut out = Vec::new();
    for path in entries.into_iter().take(max_items) {
        if let Ok(asset) = read_inline_image(&path, mime).await {
            out.push(asset);
        }
    }
    Ok(out)
}

pub(super) struct TempSubdir {
    pub dir: PathBuf,
    cleaned: bool,
}

impl TempSubdir {
    pub(super) async fn create(store_dir: &Path, prefix: &str) -> AppResult<Self> {
        let root = store_dir.join(".tmp");
        create_private_dir_async(&root).await?;
        let dir = root.join(format!("{prefix}_{}", Uuid::new_v4()));
        create_private_dir_async(&dir).await?;
        Ok(Self {
            dir,
            cleaned: false,
        })
    }

    pub(super) async fn cleanup(&mut self) {
        if self.cleaned {
            return;
        }
        self.cleaned = true;
        if let Err(err) = tokio::fs::remove_dir_all(&self.dir).await {
            tracing::debug!(path = %self.dir.display(), "failed removing temp inspection dir: {err}");
        }
    }
}

async fn create_private_dir_async(dir: &Path) -> AppResult<()> {
    tokio::fs::create_dir_all(dir).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = std::fs::Permissions::from_mode(0o700);
        tokio::fs::set_permissions(dir, perms).await?;
    }
    Ok(())
}

impl Drop for TempSubdir {
    fn drop(&mut self) {
        if self.cleaned {
            return;
        }
        if let Err(err) = std::fs::remove_dir_all(&self.dir) {
            tracing::debug!(path = %self.dir.display(), "failed removing temp inspection dir in Drop: {err}");
        }
    }
}

pub(super) fn infer_mime(path: &Path, hint: Option<&str>) -> String {
    let ext_mime = mime_from_extension(path);
    if let Some(raw_hint) = hint.map(str::trim).filter(|s| !s.is_empty()) {
        let lower = raw_hint.to_ascii_lowercase();
        let base = lower.split(';').next().unwrap_or(&lower).trim();
        let is_generic = matches!(base, "application/octet-stream" | "binary/octet-stream");
        let is_plain_over_structured = base == "text/plain"
            && matches!(
                ext_mime,
                Some(
                    "text/markdown"
                        | "application/json"
                        | "application/yaml"
                        | "application/toml"
                        | "text/csv"
                        | "text/tab-separated-values"
                        | "application/rtf"
                )
            );
        if !is_generic && !is_plain_over_structured {
            return lower;
        }
    }
    ext_mime.unwrap_or("application/octet-stream").to_string()
}

fn mime_from_extension(path: &Path) -> Option<&'static str> {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("pdf") => Some("application/pdf"),
        Some("md" | "markdown" | "mdx" | "mkd") => Some("text/markdown"),
        Some("txt" | "log") => Some("text/plain"),
        Some("json") => Some("application/json"),
        Some("yaml" | "yml") => Some("application/yaml"),
        Some("toml") => Some("application/toml"),
        Some("csv") => Some("text/csv"),
        Some("tsv") => Some("text/tab-separated-values"),
        Some("rtf") => Some("application/rtf"),
        Some("doc") => Some("application/msword"),
        Some("docx") => {
            Some("application/vnd.openxmlformats-officedocument.wordprocessingml.document")
        }
        Some("odt") => Some("application/vnd.oasis.opendocument.text"),
        Some("xls") => Some("application/vnd.ms-excel"),
        Some("xlsx") => Some("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
        Some("ods") => Some("application/vnd.oasis.opendocument.spreadsheet"),
        Some("ppt") => Some("application/vnd.ms-powerpoint"),
        Some("pptx") => {
            Some("application/vnd.openxmlformats-officedocument.presentationml.presentation")
        }
        Some("odp") => Some("application/vnd.oasis.opendocument.presentation"),
        Some("epub") => Some("application/epub+zip"),
        Some("pub") => Some("application/x-mspublisher"),
        Some("jpg" | "jpeg") => Some("image/jpeg"),
        Some("png") => Some("image/png"),
        Some("webp") => Some("image/webp"),
        Some("gif") => Some("image/gif"),
        Some("mp4" | "m4v") => Some("video/mp4"),
        Some("mov") => Some("video/quicktime"),
        Some("webm") => Some("video/webm"),
        Some("ogg" | "opus") => Some("audio/ogg"),
        Some("mp3") => Some("audio/mpeg"),
        Some("m4a") => Some("audio/mp4"),
        Some("wav") => Some("audio/wav"),
        _ => None,
    }
}

pub(super) fn classify_media_kind(mime: &str, path: &Path) -> &'static str {
    let base_mime = mime.split(';').next().unwrap_or(mime).trim();
    if base_mime == "application/pdf"
        || path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
    {
        "pdf"
    } else if let Some(fmt) = detect_rich_doc_format(base_mime, path) {
        fmt.media_kind()
    } else if base_mime.starts_with("image/") {
        "image"
    } else if base_mime.starts_with("video/") {
        "video"
    } else if base_mime.starts_with("audio/") {
        "audio"
    } else {
        "document"
    }
}

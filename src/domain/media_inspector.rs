use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine;
use serde::{Deserialize, Serialize};
use tokio::process::Command;
use tokio::time::timeout;
use uuid::Uuid;

use crate::domain::models::UntrustedContentReport;
use crate::domain::security::{enforce_private_dir, protect_untrusted_content};
use crate::error::{AppError, AppResult};

const MAX_EXTRACTED_TEXT_BYTES: usize = 64 * 1024;
const MAX_INLINE_MEDIA_BYTES: u64 = 5 * 1024 * 1024;
const MAX_PDF_TEXT_PAGES: u32 = 10;
const MAX_PDF_RENDER_PAGES: u32 = 3;
const MAX_VIDEO_FRAMES: u32 = 3;
const SUBPROCESS_TIMEOUT: Duration = Duration::from_secs(20);
const TRANSCRIBE_TIMEOUT: Duration = Duration::from_secs(45);

/// Options controlling local multimodal media inspection (audio, image, PDF, video).
#[derive(Debug, Clone, Default)]
pub struct MediaInspectOptions {
    pub extract_text: bool,
    pub inline_visuals: bool,
    pub inline_audio: bool,
    pub transcribe: bool,
    pub max_pages: Option<u32>,
    pub max_frames: Option<u32>,
}

/// Inline base64 visual (image/PDF page/video keyframe) ready for MCP `Content::image`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineVisualAsset {
    pub label: String,
    pub mime_type: String,
    pub base64_data: String,
}

/// Inline base64 audio clip ready for MCP `Content::audio` (for multimodal AI verification).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineAudioAsset {
    pub mime_type: String,
    pub base64_data: String,
}

/// Metadata + extracted text + two-layer prompt-injection security report for downloaded media.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MediaInspectionSummary {
    pub media_kind: String,
    pub file_path: String,
    pub mime_type: String,
    pub file_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extracted_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extraction_note: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rendered_assets: Vec<String>,
    pub security: UntrustedContentReport,
}

/// Complete inspection output including optional inline MCP visual/audio payloads.
#[derive(Debug, Clone)]
pub struct MediaInspectionOutput {
    pub summary: MediaInspectionSummary,
    pub inline_visuals: Vec<InlineVisualAsset>,
    pub inline_audio: Option<InlineAudioAsset>,
}

/// Validates that `media_path` resolves cleanly inside `allowed_root` (preventing path traversal).
pub fn validate_media_path_within(allowed_root: &Path, media_path: &Path) -> AppResult<PathBuf> {
    let root = std::fs::canonicalize(allowed_root).map_err(|e| {
        AppError::Validation(format!(
            "media root '{}' is not accessible: {e}",
            allowed_root.display()
        ))
    })?;
    let canon = std::fs::canonicalize(media_path).map_err(|e| {
        AppError::NotFound(format!(
            "media file '{}' not found: {e}",
            media_path.display()
        ))
    })?;
    if !canon.starts_with(&root) || !canon.is_file() {
        return Err(AppError::Validation(format!(
            "refusing to inspect path outside sandboxed media directory '{}'",
            root.display()
        )));
    }
    Ok(canon)
}

/// Inspects a downloaded WhatsApp media file (audio, image, PDF, or video) locally using
/// sandboxed, shell-free subprocesses with strict timeouts and two-layer LLM prompt-injection
/// protection (`scrub + signal detection + random-nonce isolation envelope`).
pub async fn inspect_local_media(
    store_dir: &Path,
    media_root: &Path,
    raw_path: &Path,
    mime_hint: Option<&str>,
    existing_transcript: Option<&str>,
    opts: &MediaInspectOptions,
) -> AppResult<MediaInspectionOutput> {
    let canon = validate_media_path_within(media_root, raw_path)?;
    let meta_fs = tokio::fs::metadata(&canon).await?;
    let file_bytes = meta_fs.len();
    let mime = infer_mime(&canon, mime_hint);
    let kind = classify_media_kind(&mime, &canon);

    let mut inline_visuals = Vec::new();
    let mut inline_audio = None;
    let mut extracted_text = None;
    let mut extraction_note: Option<String> = None;
    let mut rendered_assets = Vec::new();
    let mut metadata: Option<serde_json::Value> = None;

    let security = match kind {
        "pdf" => {
            let max_pages = opts.max_pages.unwrap_or(MAX_PDF_TEXT_PAGES).clamp(1, 25);
            let mut raw_text = String::new();
            if opts.extract_text {
                match extract_pdf_text(&canon, max_pages).await {
                    Ok(txt) => raw_text = txt,
                    Err(err) => {
                        extraction_note = Some(format!("pdf text extraction unavailable: {err}"));
                    }
                }
            }

            if opts.inline_visuals {
                let render_pages = opts.max_pages.unwrap_or(MAX_PDF_RENDER_PAGES).clamp(1, 5);
                match render_pdf_pages_png(store_dir, &canon, render_pages).await {
                    Ok(assets) => {
                        for (idx, asset) in assets.into_iter().enumerate() {
                            rendered_assets.push(format!("pdf_page_{}", idx + 1));
                            inline_visuals.push(asset);
                        }
                    }
                    Err(err) => {
                        append_note(
                            &mut extraction_note,
                            &format!("pdf page render unavailable: {err}"),
                        );
                    }
                }
            }

            let protected = protect_untrusted_content("pdf", &raw_text, false);
            if !protected.wrapped_text.is_empty() {
                extracted_text = Some(protected.wrapped_text);
            }
            protected.report
        }
        "audio" => {
            metadata = probe_media_metadata(&canon).await;
            let mut transcript_raw = existing_transcript
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            if transcript_raw.is_none() && opts.transcribe {
                transcript_raw = transcribe_audio_bounded(store_dir, &canon).await;
                if transcript_raw.is_none() {
                    append_note(
                        &mut extraction_note,
                        "local whisper CLI not installed; attach inline_audio=true or inspect file_path with a multimodal AI model to verify spoken words",
                    );
                }
            }
            if opts.inline_audio {
                match read_inline_audio(&canon, &mime).await {
                    Ok(asset) => inline_audio = Some(asset),
                    Err(err) => append_note(&mut extraction_note, &err.to_string()),
                }
            }
            let protected = protect_untrusted_content(
                "audio_transcript",
                transcript_raw.as_deref().unwrap_or(""),
                true,
            );
            if !protected.wrapped_text.is_empty() {
                extracted_text = Some(protected.wrapped_text);
            }
            protected.report
        }
        "video" => {
            metadata = probe_media_metadata(&canon).await;
            if opts.inline_visuals {
                let max_frames = opts.max_frames.unwrap_or(MAX_VIDEO_FRAMES).clamp(1, 5);
                match extract_video_keyframes(store_dir, &canon, max_frames).await {
                    Ok(frames) => {
                        for (idx, asset) in frames.into_iter().enumerate() {
                            rendered_assets.push(format!("video_frame_{}", idx + 1));
                            inline_visuals.push(asset);
                        }
                    }
                    Err(err) => {
                        append_note(
                            &mut extraction_note,
                            &format!("video keyframe extraction unavailable: {err}"),
                        );
                    }
                }
            }
            let mut transcript_raw = existing_transcript
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            if (opts.transcribe || opts.inline_audio)
                && let Ok(audio_tmp) = extract_video_audio_track(store_dir, &canon).await
            {
                if transcript_raw.is_none() && opts.transcribe {
                    transcript_raw = transcribe_audio_bounded(store_dir, &audio_tmp.path).await;
                    if transcript_raw.is_none() {
                        append_note(
                            &mut extraction_note,
                            "local whisper CLI not installed for video audio track",
                        );
                    }
                }
                if opts.inline_audio
                    && let Ok(asset) = read_inline_audio(&audio_tmp.path, "audio/ogg").await
                {
                    inline_audio = Some(asset);
                }
            }
            let protected = protect_untrusted_content(
                "video_transcript",
                transcript_raw.as_deref().unwrap_or(""),
                true,
            );
            if !protected.wrapped_text.is_empty() {
                extracted_text = Some(protected.wrapped_text);
            }
            protected.report
        }
        "image" => {
            if opts.inline_visuals {
                match read_inline_image(&canon, &mime).await {
                    Ok(asset) => {
                        rendered_assets.push("image_inline".to_string());
                        inline_visuals.push(asset);
                    }
                    Err(err) => append_note(&mut extraction_note, &err.to_string()),
                }
            }
            // Visual prompt-injection defense: images can embed adversarial text instructions.
            protect_untrusted_content("image", "", true).report
        }
        _ => {
            let protected = protect_untrusted_content("document", "", false);
            protected.report
        }
    };

    Ok(MediaInspectionOutput {
        summary: MediaInspectionSummary {
            media_kind: kind.to_string(),
            file_path: canon.to_string_lossy().to_string(),
            mime_type: mime,
            file_bytes,
            metadata,
            extracted_text,
            extraction_note,
            rendered_assets,
            security,
        },
        inline_visuals,
        inline_audio,
    })
}

fn append_note(slot: &mut Option<String>, msg: &str) {
    match slot {
        Some(existing) => {
            existing.push_str("; ");
            existing.push_str(msg);
        }
        None => *slot = Some(msg.to_string()),
    }
}

fn infer_mime(path: &Path, hint: Option<&str>) -> String {
    if let Some(h) = hint.map(str::trim).filter(|s| !s.is_empty()) {
        return h.to_ascii_lowercase();
    }
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("pdf") => "application/pdf",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("mp4" | "m4v") => "video/mp4",
        Some("mov") => "video/quicktime",
        Some("webm") => "video/webm",
        Some("ogg" | "opus") => "audio/ogg",
        Some("mp3") => "audio/mpeg",
        Some("m4a") => "audio/mp4",
        Some("wav") => "audio/wav",
        _ => "application/octet-stream",
    }
    .to_string()
}

fn classify_media_kind(mime: &str, path: &Path) -> &'static str {
    if mime == "application/pdf"
        || path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
    {
        "pdf"
    } else if mime.starts_with("image/") {
        "image"
    } else if mime.starts_with("video/") {
        "video"
    } else if mime.starts_with("audio/") {
        "audio"
    } else {
        "document"
    }
}

async fn read_inline_image(path: &Path, mime: &str) -> AppResult<InlineVisualAsset> {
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

async fn read_inline_audio(path: &Path, mime: &str) -> AppResult<InlineAudioAsset> {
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

async fn extract_pdf_text(pdf_path: &Path, max_pages: u32) -> AppResult<String> {
    let last_page = max_pages.to_string();
    let out = timeout(
        SUBPROCESS_TIMEOUT,
        Command::new("pdftotext")
            .args(["-f", "1", "-l", &last_page, "-nopgbrk", "--"])
            .arg(pdf_path)
            .arg("-")
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| AppError::Gateway("pdftotext timed out".to_string()))?
    .map_err(|e| AppError::Gateway(format!("pdftotext failed: {e}")))?;

    if !out.status.success() {
        return Err(AppError::Gateway(format!(
            "pdftotext exited with status {}",
            out.status
        )));
    }
    let mut text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.len() > MAX_EXTRACTED_TEXT_BYTES {
        let mut end = MAX_EXTRACTED_TEXT_BYTES;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str("\n[truncated at 64 KiB]");
    }
    Ok(text)
}

async fn render_pdf_pages_png(
    store_dir: &Path,
    pdf_path: &Path,
    max_pages: u32,
) -> AppResult<Vec<InlineVisualAsset>> {
    let tmp = TempSubdir::create(store_dir, "pdf")?;
    let prefix = tmp.dir.join("page");
    let last_page = max_pages.to_string();
    let out = timeout(
        SUBPROCESS_TIMEOUT,
        Command::new("pdftoppm")
            .args(["-png", "-r", "120", "-f", "1", "-l", &last_page, "--"])
            .arg(pdf_path)
            .arg(&prefix)
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| AppError::Gateway("pdftoppm timed out".to_string()))?
    .map_err(|e| AppError::Gateway(format!("pdftoppm failed: {e}")))?;

    if !out.status.success() {
        return Err(AppError::Gateway(format!(
            "pdftoppm exited with status {}",
            out.status
        )));
    }
    collect_dir_images(&tmp.dir, "image/png", max_pages as usize).await
}

async fn probe_media_metadata(path: &Path) -> Option<serde_json::Value> {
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

async fn extract_video_keyframes(
    store_dir: &Path,
    video_path: &Path,
    max_frames: u32,
) -> AppResult<Vec<InlineVisualAsset>> {
    let tmp = TempSubdir::create(store_dir, "vidframes")?;
    let out_pattern = tmp.dir.join("frame_%02d.jpg");
    let frames_str = max_frames.to_string();
    let out = timeout(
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
    .await
    .map_err(|_| AppError::Gateway("ffmpeg keyframe extraction timed out".to_string()))?
    .map_err(|e| AppError::Gateway(format!("ffmpeg keyframe extraction failed: {e}")))?;

    if !out.status.success() {
        return Err(AppError::Gateway(format!(
            "ffmpeg exited with status {}",
            out.status
        )));
    }
    collect_dir_images(&tmp.dir, "image/jpeg", max_frames as usize).await
}

struct TempAudioFile {
    _dir: TempSubdir,
    path: PathBuf,
}

async fn extract_video_audio_track(
    store_dir: &Path,
    video_path: &Path,
) -> AppResult<TempAudioFile> {
    let tmp = TempSubdir::create(store_dir, "vidaudio")?;
    let out_path = tmp.dir.join("track.ogg");
    let out = timeout(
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
    .await
    .map_err(|_| AppError::Gateway("ffmpeg audio extraction timed out".to_string()))?
    .map_err(|e| AppError::Gateway(format!("ffmpeg audio extraction failed: {e}")))?;

    if !out.status.success() || !out_path.exists() {
        return Err(AppError::Gateway(
            "video has no extractable audio track".to_string(),
        ));
    }
    Ok(TempAudioFile {
        _dir: tmp,
        path: out_path,
    })
}

async fn transcribe_audio_bounded(store_dir: &Path, audio_path: &Path) -> Option<String> {
    let tmp = TempSubdir::create(store_dir, "whisper").ok()?;
    let output = timeout(
        TRANSCRIBE_TIMEOUT,
        Command::new("whisper")
            .arg(audio_path)
            .args(["--model", "base", "--output_format", "txt", "--output_dir"])
            .arg(&tmp.dir)
            .kill_on_drop(true)
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    if !output.status.success() {
        return None;
    }
    let stem = audio_path.file_stem()?.to_string_lossy().to_string();
    let txt_path = tmp.dir.join(format!("{stem}.txt"));
    let mut text = tokio::fs::read_to_string(&txt_path)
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

async fn collect_dir_images(
    dir: &Path,
    mime: &str,
    max_items: usize,
) -> AppResult<Vec<InlineVisualAsset>> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    entries.sort();
    let mut out = Vec::new();
    for path in entries.into_iter().take(max_items) {
        if let Ok(asset) = read_inline_image(&path, mime).await {
            out.push(asset);
        }
    }
    Ok(out)
}

struct TempSubdir {
    dir: PathBuf,
}

impl TempSubdir {
    fn create(store_dir: &Path, prefix: &str) -> AppResult<Self> {
        let root = store_dir.join(".tmp");
        enforce_private_dir(&root)?;
        let dir = root.join(format!("{prefix}_{}", Uuid::new_v4()));
        enforce_private_dir(&dir)?;
        Ok(Self { dir })
    }
}

impl Drop for TempSubdir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

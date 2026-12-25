//! Sandboxed multimodal local media inspector with path-traversal protection, non-blocking
//! async I/O, bounded subprocess timeouts, and prompt-injection fencing across all media types.

mod av_whisper;
mod pdf_doc;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use av_whisper::{
    classify_media_kind, extract_video_audio_track, extract_video_keyframes, infer_mime,
    probe_media_metadata, read_inline_audio, read_inline_image, transcribe_audio_bounded,
};
use pdf_doc::{inspect_pdf, inspect_rich_doc};

use crate::domain::models::UntrustedContentReport;
use crate::domain::security::protect_untrusted_content;
use crate::error::{AppError, AppResult};

const MAX_VIDEO_FRAMES: u32 = 3;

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

async fn validate_media_path_within_async(
    allowed_root: &Path,
    media_path: &Path,
) -> AppResult<PathBuf> {
    let root = tokio::fs::canonicalize(allowed_root).await.map_err(|e| {
        AppError::Validation(format!(
            "media root '{}' is not accessible: {e}",
            allowed_root.display()
        ))
    })?;
    let canon = tokio::fs::canonicalize(media_path).await.map_err(|e| {
        AppError::NotFound(format!(
            "media file '{}' not found: {e}",
            media_path.display()
        ))
    })?;
    let meta = tokio::fs::metadata(&canon).await?;
    if !canon.starts_with(&root) || !meta.is_file() {
        return Err(AppError::Validation(format!(
            "refusing to inspect path outside sandboxed media directory '{}'",
            root.display()
        )));
    }
    Ok(canon)
}

/// Inspects a downloaded WhatsApp media file locally using sandboxed, shell-free subprocesses
/// with strict timeouts and two-layer LLM prompt-injection protection.
pub async fn inspect_local_media(
    store_dir: &Path,
    media_root: &Path,
    raw_path: &Path,
    mime_hint: Option<&str>,
    existing_transcript: Option<&str>,
    opts: &MediaInspectOptions,
) -> AppResult<MediaInspectionOutput> {
    let canon = validate_media_path_within_async(media_root, raw_path).await?;
    let file_bytes = tokio::fs::metadata(&canon).await?.len();
    let mime = infer_mime(&canon, mime_hint);
    let kind = classify_media_kind(&mime, &canon);

    let mut ctx = InspectContext::default();
    let security = dispatch_media_kind(
        store_dir,
        &canon,
        &mime,
        kind,
        existing_transcript,
        opts,
        &mut ctx,
    )
    .await?;

    Ok(MediaInspectionOutput {
        summary: MediaInspectionSummary {
            media_kind: kind.to_string(),
            file_path: canon.to_string_lossy().to_string(),
            mime_type: mime,
            file_bytes,
            metadata: ctx.metadata,
            extracted_text: ctx.extracted_text,
            extraction_note: ctx.extraction_note,
            rendered_assets: ctx.rendered_assets,
            security,
        },
        inline_visuals: ctx.inline_visuals,
        inline_audio: ctx.inline_audio,
    })
}

#[derive(Default)]
struct InspectContext {
    inline_visuals: Vec<InlineVisualAsset>,
    inline_audio: Option<InlineAudioAsset>,
    extracted_text: Option<String>,
    extraction_note: Option<String>,
    rendered_assets: Vec<String>,
    metadata: Option<serde_json::Value>,
}

async fn dispatch_media_kind(
    store_dir: &Path,
    canon: &Path,
    mime: &str,
    kind: &str,
    existing_transcript: Option<&str>,
    opts: &MediaInspectOptions,
    ctx: &mut InspectContext,
) -> AppResult<UntrustedContentReport> {
    match kind {
        "pdf" => {
            let out = inspect_pdf(
                store_dir,
                canon,
                opts,
                &mut ctx.extraction_note,
                &mut ctx.rendered_assets,
                &mut ctx.inline_visuals,
            )
            .await;
            ctx.metadata = out.metadata;
            ctx.extracted_text = out.extracted_text;
            Ok(out.security)
        }
        "audio" => {
            ctx.metadata = probe_media_metadata(canon).await;
            let (text, report) = inspect_audio_stream(
                store_dir,
                canon,
                mime,
                existing_transcript,
                opts,
                &mut ctx.extraction_note,
                &mut ctx.inline_audio,
            )
            .await;
            ctx.extracted_text = text;
            Ok(report)
        }
        "video" => {
            ctx.metadata = probe_media_metadata(canon).await;
            let (text, report) = inspect_video_stream(
                store_dir,
                canon,
                existing_transcript,
                opts,
                &mut ctx.extraction_note,
                &mut ctx.rendered_assets,
                &mut ctx.inline_visuals,
                &mut ctx.inline_audio,
            )
            .await;
            ctx.extracted_text = text;
            Ok(report)
        }
        "image" => {
            if opts.inline_visuals {
                match read_inline_image(canon, mime).await {
                    Ok(asset) => {
                        ctx.rendered_assets.push("image_inline".to_string());
                        ctx.inline_visuals.push(asset);
                    }
                    Err(err) => append_note(&mut ctx.extraction_note, &err.to_string()),
                }
            }
            Ok(protect_untrusted_content("image", "", true).report)
        }
        "markdown" | "text" | "word" | "spreadsheet" | "presentation" | "ebook" | "publisher" => {
            let out = inspect_rich_doc(canon, mime, kind, opts, &mut ctx.extraction_note).await?;
            ctx.metadata = out.metadata;
            ctx.extracted_text = out.extracted_text;
            Ok(out.security)
        }
        _ => Ok(protect_untrusted_content("document", "", false).report),
    }
}

async fn inspect_audio_stream(
    store_dir: &Path,
    canon: &Path,
    mime: &str,
    existing_transcript: Option<&str>,
    opts: &MediaInspectOptions,
    extraction_note: &mut Option<String>,
    inline_audio: &mut Option<InlineAudioAsset>,
) -> (Option<String>, UntrustedContentReport) {
    let mut transcript_raw = existing_transcript
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if transcript_raw.is_none() && opts.transcribe {
        transcript_raw = transcribe_audio_bounded(store_dir, canon).await;
        if transcript_raw.is_none() {
            append_note(
                extraction_note,
                "local whisper CLI not installed; attach inline_audio=true or inspect file_path with a multimodal AI model to verify spoken words",
            );
        }
    }
    if opts.inline_audio {
        match read_inline_audio(canon, mime).await {
            Ok(asset) => *inline_audio = Some(asset),
            Err(err) => append_note(extraction_note, &err.to_string()),
        }
    }
    let protected = protect_untrusted_content(
        "audio_transcript",
        transcript_raw.as_deref().unwrap_or(""),
        true,
    );
    let wrapped = (!protected.wrapped_text.is_empty()).then_some(protected.wrapped_text);
    (wrapped, protected.report)
}

#[allow(clippy::too_many_arguments)]
async fn inspect_video_stream(
    store_dir: &Path,
    canon: &Path,
    existing_transcript: Option<&str>,
    opts: &MediaInspectOptions,
    extraction_note: &mut Option<String>,
    rendered_assets: &mut Vec<String>,
    inline_visuals: &mut Vec<InlineVisualAsset>,
    inline_audio: &mut Option<InlineAudioAsset>,
) -> (Option<String>, UntrustedContentReport) {
    if opts.inline_visuals {
        let max_frames = opts.max_frames.unwrap_or(MAX_VIDEO_FRAMES).clamp(1, 5);
        match extract_video_keyframes(store_dir, canon, max_frames).await {
            Ok(frames) => {
                for (idx, asset) in frames.into_iter().enumerate() {
                    rendered_assets.push(format!("video_frame_{}", idx + 1));
                    inline_visuals.push(asset);
                }
            }
            Err(err) => append_note(
                extraction_note,
                &format!("video keyframe extraction unavailable: {err}"),
            ),
        }
    }
    let mut transcript_raw = existing_transcript
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if (opts.transcribe || opts.inline_audio)
        && let Ok(mut audio_tmp) = extract_video_audio_track(store_dir, canon).await
    {
        if transcript_raw.is_none() && opts.transcribe {
            transcript_raw = transcribe_audio_bounded(store_dir, &audio_tmp.path).await;
            if transcript_raw.is_none() {
                append_note(
                    extraction_note,
                    "local whisper CLI not installed for video audio track",
                );
            }
        }
        if opts.inline_audio
            && let Ok(asset) = read_inline_audio(&audio_tmp.path, "audio/ogg").await
        {
            *inline_audio = Some(asset);
        }
        audio_tmp.cleanup().await;
    }
    let protected = protect_untrusted_content(
        "video_transcript",
        transcript_raw.as_deref().unwrap_or(""),
        true,
    );
    let wrapped = (!protected.wrapped_text.is_empty()).then_some(protected.wrapped_text);
    (wrapped, protected.report)
}

pub(super) fn append_note(slot: &mut Option<String>, msg: &str) {
    match slot {
        Some(existing) => {
            existing.push_str("; ");
            existing.push_str(msg);
        }
        None => *slot = Some(msg.to_string()),
    }
}

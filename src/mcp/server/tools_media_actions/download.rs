//! Sandboxed media inspection and inline block helpers for `download_media`.

use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use rmcp::{ErrorData as McpError, model::ContentBlock};

use super::super::args::DownloadMediaArgs;
use super::super::{WhatsAppMcpServer, to_mcp_err};
use crate::domain::media_inspector::{
    MediaInspectOptions, inspect_local_media, validate_media_path_within,
};
use crate::domain::models::{DownloadResult, UntrustedContentReport};
use crate::domain::security::protect_untrusted_content;

const MAX_INLINE_MEDIA_BYTES: u64 = 5 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(super) struct DownloadFlags {
    pub transcribe: bool,
    pub inline_image: bool,
    pub extract_text: bool,
    pub inline_audio: bool,
}

impl DownloadFlags {
    pub(super) fn from_args(args: &DownloadMediaArgs) -> Self {
        Self {
            transcribe: args.transcribe.unwrap_or(false),
            inline_image: args.inline_image.unwrap_or(false),
            extract_text: args.extract_text.unwrap_or(false),
            inline_audio: args.inline_audio.unwrap_or(false),
        }
    }

    pub(super) fn needs_inspection(self) -> bool {
        self.extract_text || self.inline_audio || self.inline_image || self.transcribe
    }
}

pub(super) async fn build_download_blocks(
    server: &WhatsAppMcpServer,
    args: &DownloadMediaArgs,
    flags: DownloadFlags,
    out: &DownloadResult,
    raw_transcript: Option<&str>,
    payload: &mut serde_json::Value,
    mut security_report: Option<UntrustedContentReport>,
) -> Result<Vec<ContentBlock>, McpError> {
    let mut blocks: Vec<ContentBlock> = Vec::new();
    let media_root = server.store_dir.join("media");
    let mut handled_inline = false;

    if flags.needs_inspection()
        && let Some(ref path_str) = out.file_path
        && media_root.exists()
    {
        let report = inspect_sandboxed_media(
            server,
            &media_root,
            path_str,
            args,
            flags,
            out,
            raw_transcript,
            payload,
            &mut blocks,
        )
        .await?;
        security_report = Some(report);
        handled_inline = true;
    }

    if !handled_inline
        && flags.inline_image
        && let Some(ref path_str) = out.file_path
    {
        let mime = out.mime_type.as_deref();
        try_inline_image_fallback(server, path_str, mime, &mut blocks, &mut security_report)
            .await?;
    }

    if flags.inline_audio
        && let Some(ref aud_path_str) = out.audio_file_path
        && !blocks.iter().any(|b| b.as_audio().is_some())
        && media_root.exists()
    {
        let mime = out.audio_mime_type.as_deref();
        try_inline_audio_fallback(
            &media_root,
            aud_path_str,
            mime,
            &mut blocks,
            &mut security_report,
        )
        .await?;
    }

    if let Some(report) = security_report
        && let Some(obj) = payload.as_object_mut()
    {
        obj.entry("security".to_string())
            .or_insert_with(|| serde_json::to_value(report).unwrap_or_default());
    }

    Ok(blocks)
}

#[allow(clippy::too_many_arguments)]
async fn inspect_sandboxed_media(
    server: &WhatsAppMcpServer,
    media_root: &Path,
    path_str: &str,
    args: &DownloadMediaArgs,
    flags: DownloadFlags,
    out: &DownloadResult,
    raw_transcript: Option<&str>,
    payload: &mut serde_json::Value,
    blocks: &mut Vec<ContentBlock>,
) -> Result<UntrustedContentReport, McpError> {
    let opts = MediaInspectOptions {
        extract_text: flags.extract_text,
        inline_visuals: flags.inline_image,
        inline_audio: flags.inline_audio,
        transcribe: flags.transcribe,
        max_pages: args.max_pages,
        max_frames: args.max_frames,
    };
    let inspected = inspect_local_media(
        &server.store_dir,
        media_root,
        Path::new(path_str),
        out.mime_type.as_deref(),
        raw_transcript,
        &opts,
    )
    .await
    .map_err(to_mcp_err)?;
    if let Some(obj) = payload.as_object_mut() {
        obj.insert(
            "inspection".to_string(),
            serde_json::to_value(&inspected.summary).unwrap_or_default(),
        );
    }
    for visual in inspected.inline_visuals {
        blocks.push(ContentBlock::image(visual.base64_data, visual.mime_type));
    }
    if let Some(audio) = inspected.inline_audio {
        blocks.push(ContentBlock::audio(audio.base64_data, audio.mime_type));
    }
    Ok(inspected.summary.security)
}

fn infer_image_mime(mime_type: Option<&str>, path: &Path) -> String {
    mime_type
        .map(|m| m.split(';').next().unwrap_or(m).trim().to_ascii_lowercase())
        .filter(|m| !m.is_empty())
        .or_else(|| {
            path.extension().and_then(|e| e.to_str()).and_then(|ext| {
                match ext.to_ascii_lowercase().as_str() {
                    "jpg" | "jpeg" => Some("image/jpeg".to_string()),
                    "png" => Some("image/png".to_string()),
                    "webp" => Some("image/webp".to_string()),
                    "gif" => Some("image/gif".to_string()),
                    _ => None,
                }
            })
        })
        .unwrap_or_default()
}

async fn try_inline_image_fallback(
    server: &WhatsAppMcpServer,
    path_str: &str,
    mime_type: Option<&str>,
    blocks: &mut Vec<ContentBlock>,
    security_report: &mut Option<UntrustedContentReport>,
) -> Result<(), McpError> {
    let raw_path = Path::new(path_str);
    let canon = validate_media_path_within(&server.store_dir, raw_path).map_err(to_mcp_err)?;
    let mime = infer_image_mime(mime_type, &canon);
    if mime.starts_with("image/")
        && let Ok(meta) = tokio::fs::metadata(&canon).await
        && meta.len() <= MAX_INLINE_MEDIA_BYTES
        && let Ok(bytes) = tokio::fs::read(&canon).await
    {
        blocks.push(ContentBlock::image(B64.encode(bytes), mime));
        security_report.get_or_insert_with(|| protect_untrusted_content("image", "", true).report);
    }
    Ok(())
}

async fn try_inline_audio_fallback(
    media_root: &Path,
    aud_path_str: &str,
    audio_mime_type: Option<&str>,
    blocks: &mut Vec<ContentBlock>,
    security_report: &mut Option<UntrustedContentReport>,
) -> Result<(), McpError> {
    let canon_aud =
        validate_media_path_within(media_root, Path::new(aud_path_str)).map_err(to_mcp_err)?;
    if let Ok(meta) = tokio::fs::metadata(&canon_aud).await
        && meta.len() <= MAX_INLINE_MEDIA_BYTES
        && let Ok(aud_bytes) = tokio::fs::read(&canon_aud).await
    {
        let aud_mime = audio_mime_type
            .map(|m| m.split(';').next().unwrap_or(m).trim().to_ascii_lowercase())
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| "audio/ogg".to_string());
        blocks.push(ContentBlock::audio(B64.encode(aud_bytes), aud_mime));
        security_report.get_or_insert_with(|| protect_untrusted_content("audio", "", true).report);
    }
    Ok(())
}

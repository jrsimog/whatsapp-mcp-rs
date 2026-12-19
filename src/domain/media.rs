use std::path::Path;

use serde::{Deserialize, Serialize};
use whatsapp_rust::protobuf::MessageField;
use whatsapp_rust::wacore::download::MediaType;
use whatsapp_rust::waproto::whatsapp as wa;

/// High-level WhatsApp media classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaCategory {
    Image,
    Video,
    Audio,
    Document,
}

impl MediaCategory {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Document => "document",
        }
    }

    pub fn to_wa_media_type(self) -> MediaType {
        match self {
            Self::Image => MediaType::Image,
            Self::Video => MediaType::Video,
            Self::Audio => MediaType::Audio,
            Self::Document => MediaType::Document,
        }
    }
}

/// Resolved media classification, canonical MIME type, and safe file name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaInfo {
    pub category: MediaCategory,
    pub mime_type: String,
    pub file_name: String,
}

/// Upload metadata needed to construct outbound encrypted protobuf media messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadedMediaMeta {
    pub url: String,
    pub direct_path: String,
    pub media_key: Vec<u8>,
    pub file_sha256: Vec<u8>,
    pub file_enc_sha256: Vec<u8>,
    pub file_length: u64,
    pub media_key_timestamp: i64,
    pub streaming_sidecar: Option<Vec<u8>>,
}

/// Strips directory separators, traversal sequences, NUL bytes, and leading dots.
pub fn sanitize_filename(raw: &str) -> String {
    let base = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .replace(['\0', '\r', '\n'], "");

    let cleaned: String = base
        .trim()
        .trim_start_matches('.')
        .chars()
        .filter(|c| !matches!(c, '/' | '\\'))
        .collect();

    if cleaned.is_empty() || cleaned == ".." || cleaned == "." {
        "file".to_string()
    } else {
        cleaned
    }
}

/// Maps a MIME type (with media-type fallback) to a standard file extension without leading dot.
pub fn extension_for_mime(mime: Option<&str>, media_type: &str) -> &'static str {
    let normalized = mime
        .map(|m| m.split(';').next().unwrap_or(m).trim().to_ascii_lowercase())
        .unwrap_or_default();
    match normalized.as_str() {
        "image/jpeg" | "image/jpg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "image/heic" => "heic",
        "image/avif" => "avif",
        "audio/ogg" | "audio/opus" => "ogg",
        "audio/mpeg" | "audio/mp3" => "mp3",
        "audio/mp4" | "audio/aac" | "audio/x-m4a" => "m4a",
        "audio/wav" | "audio/x-wav" => "wav",
        "video/mp4" => "mp4",
        "video/quicktime" => "mov",
        "video/webm" => "webm",
        "video/3gpp" => "3gp",
        "application/pdf" => "pdf",
        "application/msword" => "doc",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => "docx",
        "application/vnd.ms-excel" => "xls",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => "xlsx",
        "application/vnd.ms-powerpoint" => "ppt",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation" => "pptx",
        "text/plain" => "txt",
        "text/csv" => "csv",
        "application/json" => "json",
        "application/zip" => "zip",
        _ => match media_type {
            "image" => "jpg",
            "audio" => "ogg",
            "video" => "mp4",
            "sticker" => "webp",
            _ => "bin",
        },
    }
}

/// Resolves a safe download filename guaranteed to carry an appropriate extension.
pub fn download_filename(
    stored_filename: Option<&str>,
    mime: Option<&str>,
    media_type: &str,
) -> String {
    let ext = extension_for_mime(mime, media_type);
    match stored_filename.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            let safe = sanitize_filename(raw);
            if Path::new(&safe).extension().is_some() {
                safe
            } else {
                format!("{safe}.{ext}")
            }
        }
        None => {
            let base = match media_type {
                "image" | "audio" | "video" | "sticker" | "document" => media_type,
                _ => "attachment",
            };
            format!("{base}.{ext}")
        }
    }
}

/// Detects media category and canonical MIME type from extension with magic-byte fallback.
pub fn detect_media(path: &Path, header_bytes: &[u8]) -> MediaInfo {
    let raw_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let file_name = sanitize_filename(raw_name);
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase());

    let from_ext = ext.as_deref().and_then(|e| match e {
        "jpg" | "jpeg" => Some((MediaCategory::Image, "image/jpeg")),
        "png" => Some((MediaCategory::Image, "image/png")),
        "gif" => Some((MediaCategory::Image, "image/gif")),
        "webp" => Some((MediaCategory::Image, "image/webp")),
        "ogg" | "opus" => Some((MediaCategory::Audio, "audio/ogg; codecs=opus")),
        "mp3" => Some((MediaCategory::Audio, "audio/mpeg")),
        "m4a" => Some((MediaCategory::Audio, "audio/mp4")),
        "wav" => Some((MediaCategory::Audio, "audio/wav")),
        "mp4" => Some((MediaCategory::Video, "video/mp4")),
        "mov" => Some((MediaCategory::Video, "video/quicktime")),
        "avi" => Some((MediaCategory::Video, "video/x-msvideo")),
        "webm" => Some((MediaCategory::Video, "video/webm")),
        "pdf" => Some((MediaCategory::Document, "application/pdf")),
        "doc" => Some((MediaCategory::Document, "application/msword")),
        "docx" => Some((
            MediaCategory::Document,
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        )),
        "xls" => Some((MediaCategory::Document, "application/vnd.ms-excel")),
        "xlsx" => Some((
            MediaCategory::Document,
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        )),
        "ppt" => Some((MediaCategory::Document, "application/vnd.ms-powerpoint")),
        "pptx" => Some((
            MediaCategory::Document,
            "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        )),
        "csv" => Some((MediaCategory::Document, "text/csv")),
        "txt" => Some((MediaCategory::Document, "text/plain")),
        "json" => Some((MediaCategory::Document, "application/json")),
        "zip" => Some((MediaCategory::Document, "application/zip")),
        _ => None,
    });

    let (category, mime_type) = from_ext
        .or_else(|| detect_magic_bytes(header_bytes))
        .unwrap_or((MediaCategory::Document, "application/octet-stream"));

    MediaInfo {
        category,
        mime_type: mime_type.to_string(),
        file_name,
    }
}

fn detect_magic_bytes(bytes: &[u8]) -> Option<(MediaCategory, &'static str)> {
    if bytes.starts_with(b"%PDF-") {
        Some((MediaCategory::Document, "application/pdf"))
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some((MediaCategory::Image, "image/png"))
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some((MediaCategory::Image, "image/jpeg"))
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some((MediaCategory::Image, "image/gif"))
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some((MediaCategory::Image, "image/webp"))
    } else if bytes.starts_with(b"OggS") {
        Some((MediaCategory::Audio, "audio/ogg; codecs=opus"))
    } else if bytes.starts_with(b"ID3")
        || (bytes.len() >= 2 && bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0)
    {
        Some((MediaCategory::Audio, "audio/mpeg"))
    } else if bytes.starts_with(b"PK\x03\x04") {
        Some((MediaCategory::Document, "application/zip"))
    } else if bytes.len() >= 8 && &bytes[4..8] == b"ftyp" {
        Some((MediaCategory::Video, "video/mp4"))
    } else {
        None
    }
}

/// Builds a `wa::Message` protobuf payload for image, video, audio, or document uploads.
///
/// For documents, always populates both `file_name` and `title` plus explicit `mimetype` so
/// WhatsApp mobile and desktop clients render PDFs and Office attachments properly.
pub fn build_media_message(
    info: &MediaInfo,
    caption: Option<&str>,
    upload: UploadedMediaMeta,
    as_voice_note: bool,
) -> wa::Message {
    build_media_message_with_context(info, caption, upload, as_voice_note, None)
}

/// Builds a `wa::Message` protobuf payload for image, video, audio, or document uploads
/// with an optional quoted-message `ContextInfo`.
pub fn build_media_message_with_context(
    info: &MediaInfo,
    caption: Option<&str>,
    upload: UploadedMediaMeta,
    as_voice_note: bool,
    context_info: Option<wa::ContextInfo>,
) -> wa::Message {
    let caption = caption
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let mut msg = wa::Message::default();

    match info.category {
        MediaCategory::Image => {
            let mut img = wa::message::ImageMessage::default();
            img.url = Some(upload.url);
            img.direct_path = Some(upload.direct_path);
            img.media_key = Some(upload.media_key);
            img.file_sha256 = Some(upload.file_sha256);
            img.file_enc_sha256 = Some(upload.file_enc_sha256);
            img.file_length = Some(upload.file_length);
            img.media_key_timestamp = Some(upload.media_key_timestamp);
            img.mimetype = Some(info.mime_type.clone());
            img.caption = caption;
            if let Some(ctx) = context_info {
                img.context_info = MessageField::some(ctx);
            }
            msg.image_message = MessageField::some(img);
        }
        MediaCategory::Video => {
            let mut vid = wa::message::VideoMessage::default();
            vid.url = Some(upload.url);
            vid.direct_path = Some(upload.direct_path);
            vid.media_key = Some(upload.media_key);
            vid.file_sha256 = Some(upload.file_sha256);
            vid.file_enc_sha256 = Some(upload.file_enc_sha256);
            vid.file_length = Some(upload.file_length);
            vid.media_key_timestamp = Some(upload.media_key_timestamp);
            vid.mimetype = Some(info.mime_type.clone());
            vid.caption = caption;
            vid.streaming_sidecar = upload.streaming_sidecar;
            if let Some(ctx) = context_info {
                vid.context_info = MessageField::some(ctx);
            }
            msg.video_message = MessageField::some(vid);
        }
        MediaCategory::Audio => {
            let mut aud = wa::message::AudioMessage::default();
            aud.url = Some(upload.url);
            aud.direct_path = Some(upload.direct_path);
            aud.media_key = Some(upload.media_key);
            aud.file_sha256 = Some(upload.file_sha256);
            aud.file_enc_sha256 = Some(upload.file_enc_sha256);
            aud.file_length = Some(upload.file_length);
            aud.media_key_timestamp = Some(upload.media_key_timestamp);
            aud.mimetype = Some(info.mime_type.clone());
            aud.ptt = Some(as_voice_note);
            aud.streaming_sidecar = upload.streaming_sidecar;
            if let Some(ctx) = context_info {
                aud.context_info = MessageField::some(ctx);
            }
            msg.audio_message = MessageField::some(aud);
        }
        MediaCategory::Document => {
            let mut doc = wa::message::DocumentMessage::default();
            doc.url = Some(upload.url);
            doc.direct_path = Some(upload.direct_path);
            doc.media_key = Some(upload.media_key);
            doc.file_sha256 = Some(upload.file_sha256);
            doc.file_enc_sha256 = Some(upload.file_enc_sha256);
            doc.file_length = Some(upload.file_length);
            doc.media_key_timestamp = Some(upload.media_key_timestamp);
            doc.mimetype = Some(info.mime_type.clone());
            doc.file_name = Some(info.file_name.clone());
            doc.title = Some(info.file_name.clone());
            doc.caption = caption;
            if let Some(ctx) = context_info {
                doc.context_info = MessageField::some(ctx);
            }
            msg.document_message = MessageField::some(doc);
        }
    }

    msg
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_upload() -> UploadedMediaMeta {
        UploadedMediaMeta {
            url: "https://mmg.whatsapp.net/v/t62.7119-24/abc".to_string(),
            direct_path: "/v/t62.7119-24/abc".to_string(),
            media_key: vec![1; 32],
            file_sha256: vec![2; 32],
            file_enc_sha256: vec![3; 32],
            file_length: 4096,
            media_key_timestamp: 1_700_000_000,
            streaming_sidecar: Some(vec![9; 16]),
        }
    }

    #[test]
    fn download_filename_preserves_or_derives_mime_extensions() {
        assert_eq!(
            download_filename(None, Some("image/jpeg"), "image"),
            "image.jpg"
        );
        assert_eq!(
            download_filename(None, Some("audio/ogg; codecs=opus"), "audio"),
            "audio.ogg"
        );
        assert_eq!(
            download_filename(None, Some("image/webp"), "sticker"),
            "sticker.webp"
        );
        assert_eq!(
            download_filename(Some("informe"), Some("application/pdf"), "document"),
            "informe.pdf"
        );
        assert_eq!(
            download_filename(Some("../../secret/report.xlsx"), None, "document"),
            "report.xlsx"
        );
    }

    #[test]
    fn detects_pdf_by_extension_and_magic_bytes() {
        let by_ext = detect_media(Path::new("/tmp/Sample_Manual.PDF"), b"");
        assert_eq!(by_ext.category, MediaCategory::Document);
        assert_eq!(by_ext.mime_type, "application/pdf");
        assert_eq!(by_ext.file_name, "Sample_Manual.PDF");

        let by_magic = detect_media(Path::new("/tmp/archivo_sin_extension"), b"%PDF-1.7\n");
        assert_eq!(by_magic.category, MediaCategory::Document);
        assert_eq!(by_magic.mime_type, "application/pdf");
    }

    #[test]
    fn detects_office_image_and_audio_formats() {
        assert_eq!(
            detect_media(Path::new("report.xlsx"), b"").mime_type,
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
        );
        assert_eq!(
            detect_media(Path::new("photo.png"), b"").category,
            MediaCategory::Image
        );
        assert_eq!(
            detect_media(Path::new("voice.ogg"), b"").mime_type,
            "audio/ogg; codecs=opus"
        );
        assert_eq!(
            detect_media(Path::new("unknown_bin"), b"\x89PNG\r\n\x1a\n").mime_type,
            "image/png"
        );
    }

    #[test]
    fn sanitizes_filenames_against_traversal() {
        assert_eq!(sanitize_filename("../../secret/doc.pdf"), "doc.pdf");
        assert_eq!(sanitize_filename(".."), "file");
        assert_eq!(sanitize_filename(".hidden.txt"), "hidden.txt");
    }

    #[test]
    fn builds_document_message_with_filename_title_and_pdf_mime() {
        let info = detect_media(Path::new("/tmp/Sample_Guide.pdf"), b"%PDF-1.4");
        let msg = build_media_message(&info, Some("  Adjunto guía  "), sample_upload(), false);
        let doc = msg
            .document_message
            .as_option()
            .expect("document_message must be set");

        assert_eq!(doc.file_name.as_deref(), Some("Sample_Guide.pdf"));
        assert_eq!(doc.title.as_deref(), Some("Sample_Guide.pdf"));
        assert_eq!(doc.mimetype.as_deref(), Some("application/pdf"));
        assert_eq!(doc.caption.as_deref(), Some("Adjunto guía"));
        assert_eq!(doc.file_length, Some(4096));
    }

    #[test]
    fn builds_ptt_audio_message_with_sidecar() {
        let info = detect_media(Path::new("/tmp/note.ogg"), b"OggS");
        let msg = build_media_message(&info, None, sample_upload(), true);
        let aud = msg
            .audio_message
            .as_option()
            .expect("audio_message must be set");

        assert_eq!(aud.ptt, Some(true));
        assert_eq!(aud.mimetype.as_deref(), Some("audio/ogg; codecs=opus"));
        assert!(aud.streaming_sidecar.is_some());
    }
}

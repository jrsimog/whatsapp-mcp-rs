use std::path::Path;

use super::proto::{MediaCategory, MediaInfo};

const MAX_FILENAME_BYTES: usize = 120;

const BLOCKED_ACTIVE_EXTENSIONS: &[&str] = &[
    "html", "htm", "xhtml", "svg", "svgz", "js", "mjs", "cjs", "exe", "bat", "cmd", "com", "pif",
    "dll", "jar", "ps1", "sh", "msi", "hta", "scr", "vbs", "wsf", "wsh", "jse", "lnk", "reg",
];

/// Strips directory separators, traversal sequences, NUL bytes, invisible Unicode/bidi spoofing,
/// leading/trailing dots and spaces, Windows reserved device names, and truncates safely to `<= 120` UTF-8 bytes.
pub fn sanitize_filename(raw: &str) -> String {
    let scrubbed = crate::domain::prompt_guard::scrub_untrusted_text(raw);
    let base = scrubbed
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .replace(['\0', '\r', '\n', '\t'], "");

    let cleaned: String = base
        .trim_matches(['.', ' '])
        .chars()
        .filter(|c| !matches!(c, '/' | '\\'))
        .collect();
    let cleaned = cleaned.trim_matches(['.', ' ']).to_string();

    if cleaned.is_empty() || cleaned == ".." || cleaned == "." {
        return "file".to_string();
    }

    let prefixed = if is_windows_reserved_name(&cleaned) {
        format!("_{cleaned}")
    } else {
        cleaned
    };

    let truncated = truncate_filename_bytes(&prefixed, MAX_FILENAME_BYTES);
    let final_name = truncated.trim_end_matches(['.', ' ']);
    if final_name.is_empty() {
        "file".to_string()
    } else {
        final_name.to_string()
    }
}

fn is_windows_reserved_name(name: &str) -> bool {
    let base = name.split('.').next().unwrap_or(name).trim_end();
    matches!(
        base.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn truncate_utf8_boundary(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn truncate_filename_bytes(name: &str, max_bytes: usize) -> String {
    if name.len() <= max_bytes {
        return name.to_string();
    }
    if let Some((stem, ext)) = name.rsplit_once('.')
        && !stem.is_empty()
        && !ext.is_empty()
        && ext.len() + 1 < max_bytes
    {
        let stem_budget = max_bytes - ext.len() - 1;
        let trimmed_stem = truncate_utf8_boundary(stem, stem_budget);
        if !trimmed_stem.is_empty() {
            return format!("{trimmed_stem}.{ext}");
        }
    }
    let cut = truncate_utf8_boundary(name, max_bytes).trim_end_matches(['.', ' ']);
    if cut.is_empty() {
        "file".to_string()
    } else {
        cut.to_string()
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
        "audio/mp4" | "audio/x-m4a" => "m4a",
        "audio/aac" => "aac",
        "audio/flac" => "flac",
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
        "application/vnd.oasis.opendocument.text" => "odt",
        "application/vnd.oasis.opendocument.spreadsheet" => "ods",
        "application/vnd.oasis.opendocument.presentation" => "odp",
        "application/rtf" | "text/rtf" => "rtf",
        "application/epub+zip" => "epub",
        "application/x-mspublisher" | "application/vnd.ms-publisher" => "pub",
        "text/markdown" | "text/x-markdown" => "md",
        "text/plain" => "txt",
        "text/csv" => "csv",
        "text/tab-separated-values" => "tsv",
        "application/json" => "json",
        "application/yaml" | "application/x-yaml" | "text/yaml" | "text/x-yaml" => "yaml",
        "application/toml" | "text/toml" => "toml",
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

fn is_same_extension_family(existing: &str, canonical: &str) -> bool {
    match canonical {
        "jpg" => matches!(existing, "jpg" | "jpeg"),
        "ogg" => matches!(existing, "ogg" | "opus"),
        "mp4" => matches!(existing, "mp4" | "m4v"),
        "m4a" => matches!(existing, "m4a" | "mp4"),
        "md" => matches!(existing, "md" | "markdown" | "mdx" | "mkd"),
        "yaml" => matches!(existing, "yaml" | "yml"),
        "txt" => matches!(existing, "txt" | "log"),
        _ => existing == canonical,
    }
}

/// Resolves a safe download filename blocking active/executable extensions and enforcing
/// consistency with known MIME types.
pub fn download_filename(
    stored_filename: Option<&str>,
    mime: Option<&str>,
    media_type: &str,
) -> String {
    let ext = extension_for_mime(mime, media_type);
    match stored_filename.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            let safe = sanitize_filename(raw);
            let existing_ext = Path::new(&safe)
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase());
            match existing_ext {
                Some(ref current) if current.is_empty() => {
                    let trimmed = safe.trim_end_matches(['.', ' ']);
                    let base = if trimmed.is_empty() { "file" } else { trimmed };
                    truncate_filename_bytes(&format!("{base}.{ext}"), MAX_FILENAME_BYTES)
                }
                Some(ref current) if BLOCKED_ACTIVE_EXTENSIONS.contains(&current.as_str()) => {
                    let stem = Path::new(&safe)
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .map(|s| s.trim_end_matches(['.', ' ']))
                        .filter(|s| !s.is_empty())
                        .unwrap_or("file");
                    truncate_filename_bytes(&format!("{stem}.{ext}"), MAX_FILENAME_BYTES)
                }
                Some(ref current) if ext != "bin" && !is_same_extension_family(current, ext) => {
                    truncate_filename_bytes(&format!("{safe}.{ext}"), MAX_FILENAME_BYTES)
                }
                Some(_) => safe,
                None => truncate_filename_bytes(&format!("{safe}.{ext}"), MAX_FILENAME_BYTES),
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

    let (category, mime_type) = ext
        .as_deref()
        .and_then(classify_extension)
        .or_else(|| detect_magic_bytes(header_bytes))
        .unwrap_or((MediaCategory::Document, "application/octet-stream"));

    MediaInfo {
        category,
        mime_type: mime_type.to_string(),
        file_name,
    }
}

fn classify_extension(ext: &str) -> Option<(MediaCategory, &'static str)> {
    match ext {
        "jpg" | "jpeg" => Some((MediaCategory::Image, "image/jpeg")),
        "png" => Some((MediaCategory::Image, "image/png")),
        "gif" => Some((MediaCategory::Image, "image/gif")),
        "webp" => Some((MediaCategory::Image, "image/webp")),
        "ogg" | "opus" => Some((MediaCategory::Audio, "audio/ogg; codecs=opus")),
        "mp3" => Some((MediaCategory::Audio, "audio/mpeg")),
        "m4a" => Some((MediaCategory::Audio, "audio/mp4")),
        "aac" => Some((MediaCategory::Audio, "audio/aac")),
        "flac" => Some((MediaCategory::Audio, "audio/flac")),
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
        "odt" => Some((
            MediaCategory::Document,
            "application/vnd.oasis.opendocument.text",
        )),
        "ods" => Some((
            MediaCategory::Document,
            "application/vnd.oasis.opendocument.spreadsheet",
        )),
        "odp" => Some((
            MediaCategory::Document,
            "application/vnd.oasis.opendocument.presentation",
        )),
        "rtf" => Some((MediaCategory::Document, "application/rtf")),
        "epub" => Some((MediaCategory::Document, "application/epub+zip")),
        "pub" => Some((MediaCategory::Document, "application/x-mspublisher")),
        "md" | "markdown" | "mdx" | "mkd" => Some((MediaCategory::Document, "text/markdown")),
        "csv" => Some((MediaCategory::Document, "text/csv")),
        "tsv" => Some((MediaCategory::Document, "text/tab-separated-values")),
        "txt" | "log" => Some((MediaCategory::Document, "text/plain")),
        "json" => Some((MediaCategory::Document, "application/json")),
        "yaml" | "yml" => Some((MediaCategory::Document, "application/yaml")),
        "toml" => Some((MediaCategory::Document, "application/toml")),
        "zip" => Some((MediaCategory::Document, "application/zip")),
        _ => None,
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

/// Detects whether a RIFF WebP byte buffer represents an animated WebP by walking RIFF chunks
/// (`VP8X` animation bit or top-level `ANIM` chunk).
pub fn is_animated_webp(bytes: &[u8]) -> bool {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return false;
    }
    let mut pos = 12usize;
    while pos.checked_add(8).is_some_and(|end| end <= bytes.len()) {
        let fourcc = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        if fourcc == b"VP8X" {
            return size >= 1 && bytes.get(pos + 8).is_some_and(|flag| (flag & 0x02) != 0);
        }
        if fourcc == b"ANIM" {
            return true;
        }
        let padded = size.saturating_add(size & 1);
        let Some(next) = pos.checked_add(8).and_then(|v| v.checked_add(padded)) else {
            return false;
        };
        if next <= pos || next > bytes.len() {
            return false;
        }
        pos = next;
    }
    false
}

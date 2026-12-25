//! Validated decoding and binary-spoof rejection for Markdown and structured plain-text files.

use serde_json::json;

use super::{ExtractedDocument, TextDocFormat};
use crate::error::{AppError, AppResult};

/// Decodes a bounded byte window of a Markdown or structured text file (UTF-8, UTF-16LE BOM,
/// or UTF-16BE BOM), rejecting disguised binary payloads before prompt-injection fencing.
pub fn extract_text_document(
    format: TextDocFormat,
    bytes: &[u8],
    file_truncated_at_scan_cap: bool,
) -> AppResult<ExtractedDocument> {
    let (decoded, encoding) = decode_text_with_binary_guard(bytes, file_truncated_at_scan_cap)?;
    let line_count = if decoded.is_empty() {
        0usize
    } else {
        decoded.lines().count()
    };

    let mut meta = json!({
        "format": format.label(),
        "encoding": encoding,
        "scanned_bytes": bytes.len(),
        "line_count": line_count,
        "scan_window_truncated": file_truncated_at_scan_cap,
    });

    if format == TextDocFormat::Json
        && !file_truncated_at_scan_cap
        && let Some(obj) = meta.as_object_mut()
    {
        let valid = serde_json::from_str::<serde_json::Value>(&decoded).is_ok();
        obj.insert("valid_json".to_string(), json!(valid));
    }

    let note = if file_truncated_at_scan_cap {
        Some("file exceeded 256 KiB scan window; inspected initial 256 KiB".to_string())
    } else {
        None
    };

    Ok(ExtractedDocument {
        source_kind: format.media_kind(),
        raw_text: decoded,
        metadata: meta,
        note,
    })
}

fn decode_text_with_binary_guard(
    bytes: &[u8],
    truncated_at_scan_cap: bool,
) -> AppResult<(String, &'static str)> {
    if bytes.is_empty() {
        return Ok((String::new(), "utf-8"));
    }

    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return decode_utf16_bom(rest, true, truncated_at_scan_cap).map(|s| (s, "utf-16le"));
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return decode_utf16_bom(rest, false, truncated_at_scan_cap).map(|s| (s, "utf-16be"));
    }

    if bytes.contains(&0) {
        return Err(AppError::Validation(
            "binary payload disguised with text extension (NUL bytes detected)".to_string(),
        ));
    }

    let body = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let (decoded, encoding) = match std::str::from_utf8(body) {
        Ok(valid) => (valid.to_string(), "utf-8"),
        Err(_) => {
            let lossy = String::from_utf8_lossy(body).into_owned();
            let replacement_count = lossy.chars().filter(|&c| c == '\u{FFFD}').count();
            let total_chars = lossy.chars().count().max(1);
            if replacement_count * 10 > total_chars {
                return Err(AppError::Validation(
                    "binary or non-text encoding disguised with text extension".to_string(),
                ));
            }
            (lossy, "utf-8-lossy")
        }
    };

    let suspicious_controls = decoded
        .chars()
        .filter(|&c| {
            let code = c as u32;
            code < 0x20 && !matches!(c, '\n' | '\r' | '\t' | '\x1b' | '\x07' | '\x0c')
        })
        .count();
    let total = decoded.chars().count().max(1);
    if suspicious_controls * 20 > total {
        return Err(AppError::Validation(
            "excessive binary control bytes in text document".to_string(),
        ));
    }

    Ok((decoded, encoding))
}

fn decode_utf16_bom(
    bytes: &[u8],
    little_endian: bool,
    truncated_at_scan_cap: bool,
) -> AppResult<String> {
    let even_len = bytes.len() & !1;
    let mut units = Vec::with_capacity(even_len / 2);
    for chunk in bytes[..even_len].chunks_exact(2) {
        let unit = if little_endian {
            u16::from_le_bytes([chunk[0], chunk[1]])
        } else {
            u16::from_be_bytes([chunk[0], chunk[1]])
        };
        if unit == 0 {
            return Err(AppError::Validation(
                "unexpected NUL code unit in UTF-16 text document".to_string(),
            ));
        }
        units.push(unit);
    }
    if truncated_at_scan_cap && units.last().is_some_and(|u| (0xD800..=0xDBFF).contains(u)) {
        let _ = units.pop();
    }
    String::from_utf16(&units)
        .map_err(|_| AppError::Validation("invalid UTF-16 sequence in text document".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_utf8_and_utf16le_markdown_and_rejects_disguised_binaries() {
        let md = b"# Titulo\nContenido con acentos: cami\xc3\xb3n.";
        let out = extract_text_document(TextDocFormat::Markdown, md, false).unwrap();
        assert_eq!(out.source_kind, "markdown");
        assert!(out.raw_text.contains("camión"));
        assert_eq!(out.metadata["encoding"], "utf-8");

        let mut utf16 = vec![0xFF, 0xFE];
        for unit in "Nota UTF-16".encode_utf16() {
            utf16.extend_from_slice(&unit.to_le_bytes());
        }
        let out16 = extract_text_document(TextDocFormat::PlainText, &utf16, false).unwrap();
        assert_eq!(out16.raw_text, "Nota UTF-16");
        assert_eq!(out16.metadata["encoding"], "utf-16le");

        let elf_disguised = b"\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00fake markdown";
        assert!(extract_text_document(TextDocFormat::Markdown, elf_disguised, false).is_err());
    }
}

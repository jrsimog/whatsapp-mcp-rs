use std::collections::BTreeMap;
use std::io::Read;

use flate2::read::DeflateDecoder;

use crate::error::{AppError, AppResult};

/// Maximum raw archive size accepted for in-memory ZIP document inspection (32 MiB).
pub const MAX_ZIP_ARCHIVE_BYTES: usize = 32 * 1024 * 1024;

/// Maximum number of central directory entries allowed in an archive.
pub const MAX_ZIP_ENTRIES: usize = 512;

/// Maximum decompressed bytes allowed for a single XML/XHTML entry (4 MiB).
pub const MAX_SINGLE_ENTRY_UNCOMPRESSED: usize = 4 * 1024 * 1024;

/// Maximum cumulative decompressed bytes allowed across an entire document archive (12 MiB).
pub const MAX_TOTAL_UNCOMPRESSED: usize = 12 * 1024 * 1024;

/// Maximum compression ratio permitted for entries larger than 256 KiB uncompressed.
pub const MAX_COMPRESSION_RATIO: usize = 100;

#[derive(Debug, Clone)]
struct ZipEntryMeta {
    method: u16,
    flags: u16,
    compressed_size: usize,
    local_header_offset: usize,
}

/// Pure-Rust bounded ZIP archive reader indexed from the Central Directory.
pub struct BoundedZipArchive<'a> {
    data: &'a [u8],
    entries: BTreeMap<String, ZipEntryMeta>,
    remaining_budget: usize,
}

impl<'a> BoundedZipArchive<'a> {
    /// Parses and validates a ZIP archive's Central Directory without decompressing entries yet.
    pub fn parse(data: &'a [u8]) -> AppResult<Self> {
        if data.len() < 22 {
            return Err(AppError::Validation(
                "archive is too small to be a valid ZIP container".to_string(),
            ));
        }
        if data.len() > MAX_ZIP_ARCHIVE_BYTES {
            return Err(AppError::Validation(format!(
                "archive exceeds {} MiB inspection limit",
                MAX_ZIP_ARCHIVE_BYTES / (1024 * 1024)
            )));
        }

        let eocd_pos = find_eocd_offset(data).ok_or_else(|| {
            AppError::Validation("missing ZIP End-of-Central-Directory signature".to_string())
        })?;
        let total_entries = read_u16_le(data, eocd_pos + 10)? as usize;
        if total_entries > MAX_ZIP_ENTRIES {
            return Err(AppError::Validation(format!(
                "ZIP archive contains {total_entries} entries, exceeding safety limit of {MAX_ZIP_ENTRIES}"
            )));
        }
        let cd_size = read_u32_le(data, eocd_pos + 12)? as usize;
        let cd_offset = read_u32_le(data, eocd_pos + 16)? as usize;
        let cd_end = cd_offset.checked_add(cd_size).ok_or_else(|| {
            AppError::Validation("overflow in ZIP Central Directory bounds".to_string())
        })?;
        if cd_end > data.len() {
            return Err(AppError::Validation(
                "truncated ZIP Central Directory".to_string(),
            ));
        }

        let entries = parse_central_directory(data, cd_offset, cd_end, total_entries)?;
        Ok(Self {
            data,
            entries,
            remaining_budget: MAX_TOTAL_UNCOMPRESSED,
        })
    }

    /// Returns sorted archive entry paths.
    pub fn entry_names(&self) -> Vec<String> {
        self.entries.keys().cloned().collect()
    }

    /// Returns `true` if `name` exists in the archive.
    pub fn contains(&self, name: &str) -> bool {
        self.entries.contains_key(name)
    }

    /// Decompresses a single entry with anti-zip-bomb caps, consuming from the archive budget.
    pub fn read_entry_bytes(&mut self, name: &str, max_bytes: usize) -> AppResult<Vec<u8>> {
        let meta = self
            .entries
            .get(name)
            .cloned()
            .ok_or_else(|| AppError::NotFound(format!("ZIP entry '{name}' not found")))?;

        if (meta.flags & 0x0001) != 0 {
            return Err(AppError::Validation(
                "encrypted ZIP entry cannot be inspected".to_string(),
            ));
        }
        let compressed = slice_local_payload(self.data, &meta)?;
        let cap = max_bytes
            .min(MAX_SINGLE_ENTRY_UNCOMPRESSED)
            .min(self.remaining_budget);
        let out = decompress_entry(name, meta.method, compressed, cap)?;
        self.remaining_budget = self.remaining_budget.saturating_sub(out.len());
        Ok(out)
    }

    /// Decompresses an entry as UTF-8 (lossy fallback for legacy XML encodings).
    pub fn read_entry_string(&mut self, name: &str, max_bytes: usize) -> AppResult<String> {
        let bytes = self.read_entry_bytes(name, max_bytes)?;
        let stripped = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
        Ok(String::from_utf8_lossy(stripped).into_owned())
    }
}

fn parse_central_directory(
    data: &[u8],
    cd_offset: usize,
    cd_end: usize,
    total_entries: usize,
) -> AppResult<BTreeMap<String, ZipEntryMeta>> {
    let mut entries = BTreeMap::new();
    let mut pos = cd_offset;
    let mut parsed = 0usize;

    while pos < cd_end && parsed < total_entries {
        if pos + 46 > cd_end || &data[pos..pos + 4] != b"PK\x01\x02" {
            return Err(AppError::Validation(
                "corrupted ZIP Central Directory entry header".to_string(),
            ));
        }
        let flags = read_u16_le(data, pos + 8)?;
        let method = read_u16_le(data, pos + 10)?;
        let compressed_size = read_u32_le(data, pos + 20)? as usize;
        let name_len = read_u16_le(data, pos + 28)? as usize;
        let extra_len = read_u16_le(data, pos + 30)? as usize;
        let comment_len = read_u16_le(data, pos + 32)? as usize;
        let local_header_offset = read_u32_le(data, pos + 42)? as usize;

        let name_start = pos + 46;
        let name_end = name_start
            .checked_add(name_len)
            .ok_or_else(|| AppError::Validation("overflow in ZIP entry name".to_string()))?;
        let next_pos = name_end
            .checked_add(extra_len)
            .and_then(|v| v.checked_add(comment_len))
            .ok_or_else(|| AppError::Validation("overflow in ZIP entry tail".to_string()))?;
        if next_pos > cd_end {
            return Err(AppError::Validation(
                "truncated ZIP Central Directory variable fields".to_string(),
            ));
        }

        let raw_name = std::str::from_utf8(&data[name_start..name_end])
            .map_err(|_| AppError::Validation("non-UTF-8 path inside ZIP archive".to_string()))?;
        validate_zip_entry_path(raw_name)?;
        if !raw_name.ends_with('/') {
            if entries.contains_key(raw_name) {
                return Err(AppError::Validation(format!(
                    "duplicate ZIP central directory entry '{raw_name}'"
                )));
            }
            entries.insert(
                raw_name.to_string(),
                ZipEntryMeta {
                    method,
                    flags,
                    compressed_size,
                    local_header_offset,
                },
            );
        }
        pos = next_pos;
        parsed += 1;
    }

    Ok(entries)
}

fn slice_local_payload<'a>(data: &'a [u8], meta: &ZipEntryMeta) -> AppResult<&'a [u8]> {
    let lh = meta.local_header_offset;
    if lh + 30 > data.len() || &data[lh..lh + 4] != b"PK\x03\x04" {
        return Err(AppError::Validation(
            "invalid ZIP Local File Header offset".to_string(),
        ));
    }
    let local_name_len = read_u16_le(data, lh + 26)? as usize;
    let local_extra_len = read_u16_le(data, lh + 28)? as usize;
    let data_start = lh
        .checked_add(30)
        .and_then(|v| v.checked_add(local_name_len))
        .and_then(|v| v.checked_add(local_extra_len))
        .ok_or_else(|| AppError::Validation("overflow in Local File Header".to_string()))?;
    let data_end = data_start
        .checked_add(meta.compressed_size)
        .ok_or_else(|| AppError::Validation("overflow in compressed data slice".to_string()))?;
    if data_end > data.len() {
        return Err(AppError::Validation(
            "truncated compressed payload in ZIP archive".to_string(),
        ));
    }
    Ok(&data[data_start..data_end])
}

fn decompress_entry(name: &str, method: u16, compressed: &[u8], cap: usize) -> AppResult<Vec<u8>> {
    match method {
        0 => {
            if compressed.len() > cap {
                return Err(AppError::Validation(
                    "ZIP stored entry exceeds uncompressed safety budget (possible zip bomb)"
                        .to_string(),
                ));
            }
            Ok(compressed.to_vec())
        }
        8 => {
            let decoder = DeflateDecoder::new(compressed);
            let mut bounded = decoder.take((cap as u64).saturating_add(1));
            let mut buf = Vec::new();
            bounded.read_to_end(&mut buf).map_err(|e| {
                AppError::Validation(format!("DEFLATE decompression failed for '{name}': {e}"))
            })?;
            if buf.len() > cap {
                return Err(AppError::Validation(
                    "ZIP entry exceeded uncompressed safety cap (possible zip bomb)".to_string(),
                ));
            }
            if buf.len() > 256 * 1024
                && buf.len()
                    > compressed
                        .len()
                        .max(64)
                        .saturating_mul(MAX_COMPRESSION_RATIO)
            {
                return Err(AppError::Validation(
                    "ZIP entry exceeded 100:1 compression ratio limit (possible zip bomb)"
                        .to_string(),
                ));
            }
            Ok(buf)
        }
        other => Err(AppError::Validation(format!(
            "unsupported ZIP compression method {other} in '{name}'"
        ))),
    }
}

fn find_eocd_offset(data: &[u8]) -> Option<usize> {
    let min_pos = data.len().saturating_sub(65_557);
    let mut i = data.len().saturating_sub(22);
    loop {
        if &data[i..i + 4] == b"PK\x05\x06" {
            let comment_len = u16::from_le_bytes([data[i + 20], data[i + 21]]) as usize;
            if i + 22 + comment_len == data.len() {
                return Some(i);
            }
        }
        if i <= min_pos {
            break;
        }
        i -= 1;
    }
    None
}

fn validate_zip_entry_path(path: &str) -> AppResult<()> {
    if path.is_empty()
        || path.contains('\0')
        || path.starts_with('/')
        || path.starts_with('\\')
        || path.contains('\\')
        || path.split('/').any(|seg| seg == "..")
    {
        return Err(AppError::Validation(format!(
            "unsafe path '{path}' inside ZIP archive"
        )));
    }
    Ok(())
}

fn read_u16_le(data: &[u8], offset: usize) -> AppResult<u16> {
    let slice = data
        .get(offset..offset + 2)
        .ok_or_else(|| AppError::Validation("unexpected EOF reading ZIP u16".to_string()))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(data: &[u8], offset: usize) -> AppResult<u32> {
    let slice = data
        .get(offset..offset + 4)
        .ok_or_else(|| AppError::Validation("unexpected EOF reading ZIP u32".to_string()))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Resolves an internal ZIP/OOXML/OPF URI reference (`%XX`-encoded, root-relative `/...`, or
/// relative `./` and `../` segments) against `base_dir` into a canonical ZIP entry path.
pub fn resolve_zip_relative_path(base_dir: &str, raw_href: &str) -> String {
    let without_frag = raw_href.split(['#', '?']).next().unwrap_or(raw_href).trim();
    let decoded = percent_decode_utf8(without_frag).replace('\\', "/");
    let mut stack: Vec<&str> = Vec::new();
    if !decoded.starts_with('/') {
        for seg in base_dir.split('/') {
            if !seg.is_empty() && seg != "." {
                stack.push(seg);
            }
        }
    }
    for seg in decoded.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                let _ = stack.pop();
            }
            other => stack.push(other),
        }
    }
    stack.join("/")
}

fn percent_decode_utf8(input: &str) -> String {
    if !input.contains('%') {
        return input.to_string();
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            )
        {
            out.push(((hi << 4) | lo) as u8);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

use std::io::Read;

use flate2::read::ZlibDecoder;

use super::lexer::{normalize_pdf_name_escapes, parse_pdf_string_token};

const MAX_FLATE_STREAM_UNCOMPRESSED: usize = 512 * 1024;
const MAX_TOTAL_FLATE_UNCOMPRESSED: usize = 4 * 1024 * 1024;
const MAX_DECOMPRESSED_STREAMS: usize = 64;

pub(super) fn collect_pdf_streams(bytes: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut total_uncompressed = 0usize;
    let mut pos = 0usize;

    while pos < bytes.len()
        && out.len() < MAX_DECOMPRESSED_STREAMS
        && total_uncompressed < MAX_TOTAL_FLATE_UNCOMPRESSED
    {
        let Some(stream_rel) = find_subslice(&bytes[pos..], b"stream") else {
            break;
        };
        let kw_pos = pos + stream_rel;
        if kw_pos > 0 && bytes[kw_pos - 1].is_ascii_alphabetic() {
            pos = kw_pos + 6;
            continue;
        }
        let Some(data_start) = skip_stream_newline(bytes, kw_pos + 6) else {
            pos = kw_pos + 6;
            continue;
        };
        let Some(end_rel) = find_subslice(&bytes[data_start..], b"endstream") else {
            break;
        };
        let raw_stream = &bytes[data_start..data_start + end_rel];
        let header_start = kw_pos.saturating_sub(256);
        let dict_text = normalize_pdf_name_escapes(&bytes[header_start..kw_pos]);
        if dict_text.contains("/FlateDecode") {
            let budget = MAX_FLATE_STREAM_UNCOMPRESSED
                .min(MAX_TOTAL_FLATE_UNCOMPRESSED.saturating_sub(total_uncompressed));
            let decoder = ZlibDecoder::new(raw_stream);
            let mut bounded = decoder.take((budget + 1) as u64);
            let mut buf = Vec::new();
            if bounded.read_to_end(&mut buf).is_ok() && !buf.is_empty() {
                if buf.len() > budget {
                    buf.truncate(budget);
                }
                total_uncompressed += buf.len();
                out.push(normalize_pdf_name_escapes(&buf));
            }
        }
        pos = data_start + end_rel + 9;
    }
    out
}

fn skip_stream_newline(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) == Some(&b'\r') && bytes.get(start + 1) == Some(&b'\n') {
        Some(start + 2)
    } else if matches!(bytes.get(start), Some(b'\n' | b'\r')) {
        Some(start + 1)
    } else {
        None
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Inspects a PDF content stream in a single allocation-free pass using a 3-token sliding window
/// to detect `(invisible_render_mode_3tr, microscopic_font_tf, white_fill_text)`.
pub(super) fn inspect_stream_hidden_ops(stream: &str) -> (bool, bool, bool) {
    let mut in_bt = false;
    let mut invisible_tr = false;
    let mut microscopic_tf = false;
    let mut white_fill = false;
    let (mut p3, mut p2, mut p1) = ("", "", "");

    for tok in stream.split_whitespace() {
        match tok {
            "BT" => in_bt = true,
            "ET" => in_bt = false,
            "Tr" if in_bt && p1 == "3" => invisible_tr = true,
            "Tf" if in_bt && p1.parse::<f32>().is_ok_and(|sz| sz.abs() < 1.0) => {
                microscopic_tf = true;
            }
            "rg" if in_bt => {
                if let (Ok(r), Ok(g), Ok(b)) =
                    (p3.parse::<f32>(), p2.parse::<f32>(), p1.parse::<f32>())
                    && r >= 0.99
                    && g >= 0.99
                    && b >= 0.99
                {
                    white_fill = true;
                }
            }
            "g" if in_bt && p1.parse::<f32>().is_ok_and(|gray| gray >= 0.99) => {
                white_fill = true;
            }
            _ => {}
        }
        p3 = p2;
        p2 = p1;
        p1 = tok;
        if invisible_tr && microscopic_tf && white_fill {
            break;
        }
    }

    (invisible_tr, microscopic_tf, white_fill)
}

/// Extracts literal and hex text tokens inside `BT ... ET` blocks in linear `O(N)` time.
pub(super) fn extract_bt_et_text(stream: &str) -> String {
    let mut out = Vec::new();
    let mut rest = stream;

    while let Some(bt_idx) = rest.find("BT") {
        let after_bt = &rest[bt_idx + 2..];
        let (block, next_rest) = match after_bt.find("ET") {
            Some(et_idx) => (&after_bt[..et_idx], &after_bt[et_idx + 2..]),
            None => (after_bt, ""),
        };
        scan_bt_block(block, &mut out);
        rest = next_rest;
    }
    out.join(" ")
}

fn scan_bt_block(block: &str, out: &mut Vec<String>) {
    let last_gt = block.rfind('>');
    let mut offset = 0usize;

    while offset < block.len() {
        let slice = &block[offset..];
        let Some(open_rel) = slice.find(['(', '<']) else {
            break;
        };
        let abs_pos = offset + open_rel;
        let candidate = &block[abs_pos..];
        if let Some(after_dict) = candidate.strip_prefix("<<") {
            offset = abs_pos + (candidate.len() - after_dict.len());
            continue;
        }
        if candidate.starts_with('<') && last_gt.is_none_or(|gt_pos| gt_pos <= abs_pos) {
            offset = abs_pos + 1;
            continue;
        }
        if let Some((decoded, consumed)) = parse_pdf_string_token(candidate) {
            let trimmed = decoded.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_string());
            }
            let step = if consumed > 0 {
                consumed
            } else {
                candidate.chars().next().map_or(1, char::len_utf8)
            };
            offset = abs_pos + step;
        } else {
            offset = abs_pos + candidate.chars().next().map_or(1, char::len_utf8);
        }
    }
}

//! Linear `O(N)` Markdown, CommonMark, and HTML remote-beacon defanging and comment surfacing.

mod html;

use std::collections::HashMap;

pub(super) use self::html::{defang_html_remote_images, has_remote_html_image};

const MAX_URL_PAREN_DEPTH: usize = 4;
const MAX_INLINE_DEST_BYTES: usize = 4096;
const MAX_DEFANGED_ALT_BYTES: usize = 256;

#[derive(Clone, Copy)]
struct OpenBracket {
    input_start: usize,
    out_start: usize,
    is_image: bool,
}

pub(super) fn is_markdown_ref_comment_line(line: &str) -> bool {
    let trimmed = line.trim();
    let lower = trimmed.to_ascii_lowercase();
    let rest = if let Some(after) = lower.strip_prefix("[//]:") {
        after.trim_start()
    } else if let Some(after) = lower.strip_prefix("[comment]:") {
        after.trim_start()
    } else {
        return false;
    };
    rest.starts_with('#') || rest.starts_with('<')
}

pub(super) fn surface_html_comments(input: &str) -> (String, usize) {
    if !input.contains("<!--") {
        return (input.to_string(), 0);
    }
    let mut out = String::with_capacity(input.len() + 32);
    let mut rest = input;
    let mut count = 0usize;

    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + 4..];
        if let Some(end) = after_open.find("-->") {
            let body = after_open[..end].trim();
            out.push_str("[HIDDEN_HTML_COMMENT: ");
            out.push_str(body);
            out.push(']');
            rest = &after_open[end + 3..];
            count += 1;
        } else {
            let body = after_open.trim();
            out.push_str("[HIDDEN_HTML_COMMENT: ");
            out.push_str(body);
            out.push(']');
            rest = "";
            count += 1;
            break;
        }
    }
    out.push_str(rest);
    (out, count)
}

pub(super) fn surface_markdown_ref_comments(input: &str) -> (String, usize) {
    let mut count = 0usize;
    let mut lines_out = Vec::new();

    for line in input.split('\n') {
        let trimmed = line.trim();
        if is_markdown_ref_comment_line(trimmed) {
            count += 1;
            lines_out.push(format!("[HIDDEN_MARKDOWN_COMMENT: {trimmed}]"));
        } else {
            lines_out.push(line.to_string());
        }
    }
    if count == 0 {
        (input.to_string(), 0)
    } else {
        (lines_out.join("\n"), count)
    }
}

pub(super) fn has_remote_markdown_image(input: &str) -> bool {
    if !input.contains("![") {
        return false;
    }
    let remote_refs = collect_remote_ref_definitions(input);
    let bytes = input.as_bytes();
    let mut stack: Vec<OpenBracket> = Vec::new();
    let mut pos = 0usize;

    while pos < bytes.len() {
        match bytes[pos] {
            b'\\' => pos = next_escaped_offset(input, pos),
            b'\n' | b'\r' => {
                stack.clear();
                pos += 1;
            }
            b'!' if bytes.get(pos + 1) == Some(&b'[') => {
                stack.push(OpenBracket {
                    input_start: pos,
                    out_start: 0,
                    is_image: true,
                });
                pos += 2;
            }
            b'[' => {
                stack.push(OpenBracket {
                    input_start: pos,
                    out_start: 0,
                    is_image: false,
                });
                pos += 1;
            }
            b']' => {
                if let Some(open) = stack.pop()
                    && open.is_image
                {
                    let alt = &input[open.input_start + 2..pos];
                    if match_remote_image_tail(input, bytes, alt, pos, &remote_refs).is_some() {
                        return true;
                    }
                }
                pos += 1;
            }
            _ => pos += 1,
        }
    }
    false
}

pub(super) fn defang_markdown_remote_images(input: &str) -> (String, usize) {
    if !input.contains("![") {
        return (input.to_string(), 0);
    }
    let remote_refs = collect_remote_ref_definitions(input);
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len() + 32);
    let mut stack: Vec<OpenBracket> = Vec::new();
    let mut pos = 0usize;
    let mut count = 0usize;

    while pos < bytes.len() {
        match bytes[pos] {
            b'\\' => {
                let next = next_escaped_offset(input, pos);
                out.push_str(&input[pos..next]);
                pos = next;
            }
            b'\n' | b'\r' => {
                stack.clear();
                out.push(bytes[pos] as char);
                pos += 1;
            }
            b'!' if bytes.get(pos + 1) == Some(&b'[') => {
                stack.push(OpenBracket {
                    input_start: pos,
                    out_start: out.len(),
                    is_image: true,
                });
                out.push_str("![");
                pos += 2;
            }
            b'[' => {
                stack.push(OpenBracket {
                    input_start: pos,
                    out_start: out.len(),
                    is_image: false,
                });
                out.push('[');
                pos += 1;
            }
            b']' => {
                if let Some(open) = stack.pop()
                    && open.is_image
                {
                    let raw_alt = &input[open.input_start + 2..pos];
                    if let Some((remote_url, end_idx)) =
                        match_remote_image_tail(input, bytes, raw_alt, pos, &remote_refs)
                    {
                        let badge =
                            format_defanged_markdown_image(&out[open.out_start + 2..], remote_url);
                        out.truncate(open.out_start);
                        out.push_str(&badge);
                        count += 1;
                        pos = end_idx;
                        continue;
                    }
                }
                out.push(']');
                pos += 1;
            }
            _ => {
                let ch = input[pos..].chars().next().unwrap_or('\0');
                let step = ch.len_utf8().max(1);
                out.push(ch);
                pos += step;
            }
        }
    }
    (out, count)
}

fn format_defanged_markdown_image(rendered_alt: &str, remote_url: &str) -> String {
    let capped_end = rendered_alt.floor_char_boundary(MAX_DEFANGED_ALT_BYTES);
    let safe_alt = rendered_alt[..capped_end].replace('"', "'");
    let safe_url = remote_url.replace('"', "%22");
    format!("[EXTERNAL_IMAGE_DEFANGED alt=\"{safe_alt}\" url=\"{safe_url}\"]")
}

fn next_escaped_offset(input: &str, backslash_pos: usize) -> usize {
    let after = backslash_pos + 1;
    if after >= input.len() {
        input.len()
    } else {
        let step = input[after..].chars().next().map_or(1, char::len_utf8);
        after + step
    }
}

fn match_remote_image_tail<'a>(
    input: &'a str,
    bytes: &[u8],
    alt: &str,
    close_alt: usize,
    remote_refs: &'a HashMap<String, String>,
) -> Option<(&'a str, usize)> {
    if bytes.get(close_alt + 1) == Some(&b'(') {
        let url_start = close_alt + 2;
        if !starts_with_remote_dest_candidate(bytes, url_start) {
            return None;
        }
        let close_paren = scan_inline_closing_paren(bytes, url_start)?;
        let raw_spec = &input[url_start..close_paren];
        let remote_url = extract_remote_url_dest(raw_spec)?;
        return Some((remote_url, close_paren + 1));
    }

    if remote_refs.is_empty() {
        return None;
    }

    if bytes.get(close_alt + 1) == Some(&b'[')
        && let Some(close_ref) = scan_simple_ref_label(bytes, close_alt + 2)
    {
        let raw_label = input[close_alt + 2..close_ref].trim();
        let key = if raw_label.is_empty() {
            alt.trim().to_ascii_lowercase()
        } else {
            raw_label.to_ascii_lowercase()
        };
        if let Some(resolved) = remote_refs.get(&key) {
            return Some((resolved.as_str(), close_ref + 1));
        }
    }

    let shortcut_key = alt.trim().to_ascii_lowercase();
    remote_refs
        .get(&shortcut_key)
        .map(|u| (u.as_str(), close_alt + 1))
}

fn scan_simple_ref_label(bytes: &[u8], start: usize) -> Option<usize> {
    let mut j = start;
    while j < bytes.len() && j - start <= 256 {
        match bytes[j] {
            b']' => return Some(j),
            b'[' | b'\n' | b'\r' => return None,
            _ => j += 1,
        }
    }
    None
}

fn skip_dest_leading_ws(bytes: &[u8], mut k: usize) -> usize {
    while bytes.get(k).is_some_and(|&b| b == b' ' || b == b'\t') {
        k += 1;
    }
    if bytes.get(k) == Some(&b'\r') && bytes.get(k + 1) == Some(&b'\n') {
        k += 2;
    } else if bytes.get(k) == Some(&b'\n') {
        k += 1;
    } else {
        return k;
    }
    while bytes.get(k).is_some_and(|&b| b == b' ' || b == b'\t') {
        k += 1;
    }
    k
}

fn starts_with_remote_dest_candidate(bytes: &[u8], start: usize) -> bool {
    let mut k = skip_dest_leading_ws(bytes, start);
    if bytes.get(k) == Some(&b'<') {
        k += 1;
        while bytes.get(k).is_some_and(|&b| b == b' ' || b == b'\t') {
            k += 1;
        }
    }
    is_remote_http_or_proto_rel_bytes(&bytes[k..])
}

fn scan_inline_closing_paren(bytes: &[u8], start: usize) -> Option<usize> {
    let mut k = skip_dest_leading_ws(bytes, start);
    let max_end = bytes.len().min(start.saturating_add(MAX_INLINE_DEST_BYTES));
    if bytes.get(k) == Some(&b'<') {
        k += 1;
        while k < max_end {
            match bytes[k] {
                b'>' => {
                    k += 1;
                    break;
                }
                b'<' | b'\n' | b'\r' => return None,
                _ => k += 1,
            }
        }
    }

    let mut depth = 0usize;
    let mut saw_inner_newline = false;
    while k < max_end {
        match bytes[k] {
            b'\\' => k = (k + 2).min(max_end),
            b'\r' => {
                if saw_inner_newline {
                    return None;
                }
                saw_inner_newline = true;
                k += if bytes.get(k + 1) == Some(&b'\n') {
                    2
                } else {
                    1
                };
            }
            b'\n' => {
                if saw_inner_newline {
                    return None;
                }
                saw_inner_newline = true;
                k += 1;
            }
            b'(' => {
                depth += 1;
                if depth > MAX_URL_PAREN_DEPTH {
                    return None;
                }
                k += 1;
            }
            b')' => {
                if depth == 0 {
                    return Some(k);
                }
                depth -= 1;
                k += 1;
            }
            _ => k += 1,
        }
    }
    None
}

fn collect_remote_ref_definitions(input: &str) -> HashMap<String, String> {
    let mut defs = HashMap::new();
    let mut lines = input.lines().peekable();
    while let Some(line) = lines.next() {
        if is_markdown_ref_comment_line(line) {
            continue;
        }
        let trimmed = line.trim_start();
        let Some(after_open) = trimmed.strip_prefix('[') else {
            continue;
        };
        let Some(close_rel) = after_open.find("]:") else {
            continue;
        };
        let label = after_open[..close_rel].trim();
        if label.is_empty() || label.contains('[') || label.contains(']') {
            continue;
        }
        let inline_dest = after_open[close_rel + 2..].trim();
        let resolved = if !inline_dest.is_empty() {
            extract_remote_url_dest(inline_dest).map(str::to_string)
        } else if let Some(&next_line) = lines.peek() {
            let next_trimmed = next_line.trim();
            if !next_trimmed.is_empty() && !is_markdown_ref_comment_line(next_line) {
                extract_remote_url_dest(next_trimmed).map(|u| {
                    let s = u.to_string();
                    lines.next();
                    s
                })
            } else {
                None
            }
        } else {
            None
        };
        if let Some(remote_url) = resolved {
            defs.insert(label.to_ascii_lowercase(), remote_url);
        }
    }
    defs
}

fn extract_remote_url_dest(raw_spec: &str) -> Option<&str> {
    let trimmed = raw_spec.trim();
    if let Some(after_lt) = trimmed.strip_prefix('<') {
        let close_gt = after_lt.find('>')?;
        let inner = after_lt[..close_gt].trim();
        return is_remote_http_or_proto_rel_bytes(inner.as_bytes()).then_some(inner);
    }
    let dest = trimmed.split_ascii_whitespace().next()?;
    is_remote_http_or_proto_rel_bytes(dest.as_bytes()).then_some(dest)
}

fn is_remote_http_or_proto_rel_bytes(bytes: &[u8]) -> bool {
    let has_https = bytes.len() > 8 && bytes[..8].eq_ignore_ascii_case(b"https://");
    let has_http = bytes.len() > 7 && bytes[..7].eq_ignore_ascii_case(b"http://");
    let has_proto_rel = bytes.starts_with(b"//")
        && bytes
            .get(2)
            .is_some_and(|&b| b != b'/' && !b.is_ascii_whitespace() && b != b'>' && b != b')');
    has_https || has_http || has_proto_rel
}

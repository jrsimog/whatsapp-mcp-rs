//! Quote-aware `O(N)` HTML `<img` and `<image` remote-beacon detection and defanging.

use super::is_remote_http_or_proto_rel_bytes;

pub(in crate::domain::prompt_guard) fn has_remote_html_image(raw_or_lower: &str) -> bool {
    let bytes = raw_or_lower.as_bytes();
    let mut idx = 0usize;

    while let Some((tag_start, after_name)) = find_next_img_tag_open(bytes, idx) {
        if let Some(close_gt) = find_quote_aware_tag_close(bytes, after_name) {
            if tag_has_remote_src(&raw_or_lower[after_name..close_gt]) {
                return true;
            }
            idx = close_gt + 1;
        } else {
            let tail = &raw_or_lower[after_name..];
            let mut cap = tail.len().min(4096);
            while cap > 0 && !tail.is_char_boundary(cap) {
                cap -= 1;
            }
            return tag_has_remote_src(&tail[..cap]);
        }
        if idx <= tag_start {
            idx = tag_start + 1;
        }
    }
    false
}

pub(in crate::domain::prompt_guard) fn defang_html_remote_images(input: &str) -> (String, usize) {
    let bytes = input.as_bytes();
    if find_next_img_tag_open(bytes, 0).is_none() {
        return (input.to_string(), 0);
    }

    let mut out = String::with_capacity(input.len() + 32);
    let mut idx = 0usize;
    let mut count = 0usize;

    while let Some((start, after_name)) = find_next_img_tag_open(bytes, idx) {
        out.push_str(&input[idx..start]);
        let Some(close_gt) = find_quote_aware_tag_close(bytes, after_name) else {
            let tail_attrs = &input[after_name..];
            let tail_orig = &input[start..];
            if tag_has_remote_src(tail_attrs) {
                let inner = sanitize_defanged_tag_inner(tail_orig);
                out.push_str(&format!("[EXTERNAL_HTML_IMG_DEFANGED {inner}]"));
                count += 1;
            } else {
                out.push_str(tail_orig);
            }
            return (out, count);
        };

        let end = close_gt + 1;
        let tag_attrs = &input[after_name..close_gt];
        let tag_orig = &input[start..end];
        if tag_has_remote_src(tag_attrs) {
            let inner = sanitize_defanged_tag_inner(tag_orig);
            out.push_str(&format!("[EXTERNAL_HTML_IMG_DEFANGED {inner}]"));
            count += 1;
        } else {
            out.push_str(tag_orig);
        }
        idx = end;
    }
    out.push_str(&input[idx..]);
    (out, count)
}

fn sanitize_defanged_tag_inner(tag_orig: &str) -> String {
    let trimmed = tag_orig
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim();
    if trimmed.contains('<') {
        trimmed.replace('<', "&lt;")
    } else {
        trimmed.to_string()
    }
}

fn find_next_img_tag_open(bytes: &[u8], from: usize) -> Option<(usize, usize)> {
    let mut i = from;
    while i + 3 < bytes.len() {
        let rel = bytes[i..].iter().position(|&b| b == b'<')?;
        let pos = i + rel;
        let rest = &bytes[pos + 1..];
        let name_len = if rest.len() >= 5 && rest[..5].eq_ignore_ascii_case(b"image") {
            Some(5usize)
        } else if rest.len() >= 3 && rest[..3].eq_ignore_ascii_case(b"img") {
            Some(3usize)
        } else {
            None
        };
        if let Some(len) = name_len {
            let after = pos + 1 + len;
            let boundary_ok = bytes
                .get(after)
                .is_none_or(|&b| !b.is_ascii_alphanumeric() && b != b'-' && b != b'_');
            if boundary_ok {
                return Some((pos, after));
            }
        }
        i = pos + 1;
    }
    None
}

fn find_quote_aware_tag_close(bytes: &[u8], start: usize) -> Option<usize> {
    let mut j = start;
    let mut quote: Option<u8> = None;
    while j < bytes.len() {
        let b = bytes[j];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            return Some(j);
        }
        j += 1;
    }
    None
}

fn tag_has_remote_src(attrs: &str) -> bool {
    let bytes = attrs.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let name_start = i;
        while i < bytes.len()
            && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'-' | b'_' | b':'))
        {
            i += 1;
        }
        let attr_name = &bytes[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if bytes.get(i) != Some(&b'=') {
            if i == name_start {
                let step = attrs[i..].chars().next().map_or(1, char::len_utf8);
                i += step;
            }
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let val_slice = if let Some(&q @ (b'"' | b'\'')) = bytes.get(i) {
            i += 1;
            let v_start = i;
            while i < bytes.len() && bytes[i] != q {
                i += 1;
            }
            let v = &attrs[v_start..i];
            if i < bytes.len() {
                i += 1;
            }
            v
        } else {
            let v_start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                i += 1;
            }
            &attrs[v_start..i]
        };

        let is_url_attr = attr_name.eq_ignore_ascii_case(b"src")
            || attr_name.eq_ignore_ascii_case(b"srcset")
            || attr_name.eq_ignore_ascii_case(b"href")
            || attr_name.eq_ignore_ascii_case(b"xlink:href");
        if is_url_attr && attr_value_is_remote(attr_name, val_slice) {
            return true;
        }
    }
    false
}

fn attr_value_is_remote(attr_name: &[u8], raw_val: &str) -> bool {
    let decoded = decode_basic_html_entities(raw_val);
    let cleaned: String = decoded
        .chars()
        .filter(|&c| !matches!(c, '\t' | '\n' | '\r'))
        .collect();
    if attr_name.eq_ignore_ascii_case(b"srcset") {
        cleaned.split(',').any(|entry| {
            entry
                .split_ascii_whitespace()
                .next()
                .is_some_and(|u| is_remote_http_or_proto_rel_bytes(u.as_bytes()))
        })
    } else {
        let trimmed = cleaned.trim();
        is_remote_http_or_proto_rel_bytes(trimmed.as_bytes())
    }
}

fn decode_basic_html_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'&'
            && let Some((ch, consumed)) = decode_entity_at(&input[i + 1..])
        {
            out.push(ch);
            i += 1 + consumed;
            continue;
        }
        let ch = input[i..].chars().next().unwrap_or('\0');
        let step = ch.len_utf8().max(1);
        out.push(ch);
        i += step;
    }
    out
}

fn decode_entity_at(after_amp: &str) -> Option<(char, usize)> {
    let max_scan = after_amp.len().min(16);
    let window = &after_amp[..after_amp.floor_char_boundary(max_scan)];
    if let Some(semi) = window.find(';') {
        let token = &window[..semi];
        if let Some(ch) = parse_entity_token(token) {
            return Some((ch, semi + 1));
        }
    }
    if let Some(num_rest) = window.strip_prefix('#') {
        let (radix, digits_slice, prefix_len) = if let Some(hex) = num_rest
            .strip_prefix('x')
            .or_else(|| num_rest.strip_prefix('X'))
        {
            let len = hex.bytes().take_while(u8::is_ascii_hexdigit).count();
            (16u32, &hex[..len], 2 + len)
        } else {
            let len = num_rest.bytes().take_while(u8::is_ascii_digit).count();
            (10u32, &num_rest[..len], 1 + len)
        };
        if !digits_slice.is_empty()
            && let Ok(code) = u32::from_str_radix(digits_slice, radix)
            && let Some(ch) = char::from_u32(code)
        {
            return Some((ch, prefix_len));
        }
    }
    None
}

fn parse_entity_token(token: &str) -> Option<char> {
    if let Some(num) = token.strip_prefix('#') {
        let code = if let Some(hex) = num.strip_prefix('x').or_else(|| num.strip_prefix('X')) {
            u32::from_str_radix(hex, 16).ok()?
        } else {
            num.parse::<u32>().ok()?
        };
        return char::from_u32(code);
    }
    match token.to_ascii_lowercase().as_str() {
        "colon" => Some(':'),
        "sol" => Some('/'),
        "tab" => Some('\t'),
        "newline" => Some('\n'),
        "amp" => Some('&'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ => None,
    }
}

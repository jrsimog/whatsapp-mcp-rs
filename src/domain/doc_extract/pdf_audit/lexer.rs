pub(super) fn latin1_to_string(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

/// Decodes PDF `#XX` hexadecimal escapes exclusively within raw-byte PDF `/Name` tokens outside
/// literal `(...)` strings and `%` comments, in strict `O(N)` time without double-encoding
/// non-ASCII Latin-1 or UTF-16BE string bytes.
pub(super) fn normalize_pdf_name_escapes(bytes: &[u8]) -> String {
    if !bytes.contains(&b'#') {
        return latin1_to_string(bytes);
    }
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0usize;
    let mut in_name = false;
    let mut paren_depth = 0u32;
    let mut escaped = false;
    let mut in_comment = false;

    while i < bytes.len() {
        let b = bytes[i];
        if in_comment {
            if matches!(b, b'\n' | b'\r') {
                in_comment = false;
            }
            out.push(char::from(b));
            i += 1;
            continue;
        }
        if paren_depth > 0 {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'(' {
                paren_depth = paren_depth.saturating_add(1);
            } else if b == b')' {
                paren_depth -= 1;
            }
            out.push(char::from(b));
            i += 1;
            continue;
        }
        if in_name {
            if b == b'#'
                && i + 2 < bytes.len()
                && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
            {
                let decoded = (hi << 4) | lo;
                if decoded != 0 {
                    out.push(char::from(decoded));
                    i += 3;
                    continue;
                }
            }
            if is_pdf_name_delimiter(b) {
                in_name = b == b'/';
                if b == b'(' {
                    paren_depth = 1;
                } else if b == b'%' {
                    in_comment = true;
                }
            }
            out.push(char::from(b));
            i += 1;
        } else {
            if b == b'/' {
                in_name = true;
            } else if b == b'(' {
                paren_depth = 1;
            } else if b == b'%' {
                in_comment = true;
            }
            out.push(char::from(b));
            i += 1;
        }
    }
    out
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn is_pdf_name_delimiter(b: u8) -> bool {
    b.is_ascii_whitespace()
        || matches!(
            b,
            b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
        )
}

pub(super) fn contains_pdf_name_token(hay: &str, token: &str) -> bool {
    let mut idx = 0usize;
    while let Some(rel) = hay[idx..].find(token) {
        let end = idx + rel + token.len();
        let next = hay[end..].chars().next();
        if next.is_none_or(|c| !c.is_ascii_alphanumeric()) {
            return true;
        }
        idx = end;
    }
    false
}

pub(super) fn extract_pdf_dict_string_values(
    hay: &str,
    key: &str,
    max_items: usize,
) -> Vec<String> {
    let needle = format!("/{key}");
    let last_gt = hay.rfind('>');
    let mut results = Vec::new();
    let mut idx = 0usize;

    while let Some(rel) = hay[idx..].find(&needle) {
        let after_key = idx + rel + needle.len();
        let next_ch = hay[after_key..].chars().next();
        if next_ch.is_some_and(|c| c.is_ascii_alphanumeric()) {
            idx = after_key;
            continue;
        }
        let tail = &hay[after_key..];
        let rest = tail.trim_start();
        let ws_len = tail.len() - rest.len();
        if rest.starts_with('<')
            && !rest.starts_with("<<")
            && last_gt.is_none_or(|g| g <= after_key + ws_len)
        {
            idx = after_key;
            continue;
        }
        if let Some((decoded, consumed)) = parse_pdf_string_token(rest) {
            if !decoded.is_empty() {
                results.push(decoded);
                if results.len() >= max_items {
                    break;
                }
            }
            idx = after_key + ws_len + consumed.max(1);
        } else {
            idx = after_key;
        }
    }
    results
}

pub(super) fn parse_pdf_string_token(s: &str) -> Option<(String, usize)> {
    let first = s.chars().next()?;
    if first == '(' {
        parse_pdf_literal_string(s)
    } else if first == '<' && !s.starts_with("<<") {
        parse_pdf_hex_string(s)
    } else {
        None
    }
}

fn parse_pdf_literal_string(s: &str) -> Option<(String, usize)> {
    let mut bytes = Vec::new();
    let mut depth = 0i32;
    let mut chars = s.char_indices().peekable();
    let mut end_idx = s.len();

    while let Some((idx, ch)) = chars.next() {
        if ch == '(' && depth == 0 && idx == 0 {
            depth = 1;
            continue;
        }
        if ch == '\\' {
            if let Some((_, esc)) = chars.next() {
                match esc {
                    'n' => bytes.push(b'\n'),
                    'r' => bytes.push(b'\r'),
                    't' => bytes.push(b'\t'),
                    '(' => bytes.push(b'('),
                    ')' => bytes.push(b')'),
                    '\\' => bytes.push(b'\\'),
                    d if ('0'..='7').contains(&d) => {
                        let mut oct = String::from(d);
                        for _ in 0..2 {
                            if let Some(&(_, od)) = chars.peek()
                                && ('0'..='7').contains(&od)
                            {
                                oct.push(od);
                                let _ = chars.next();
                            }
                        }
                        if let Ok(val) = u8::from_str_radix(&oct, 8) {
                            bytes.push(val);
                        }
                    }
                    other => bytes.push(other as u8),
                }
            }
            continue;
        }
        if ch == '(' {
            depth += 1;
            bytes.push(b'(');
        } else if ch == ')' {
            depth -= 1;
            if depth <= 0 {
                end_idx = idx + 1;
                break;
            }
            bytes.push(b')');
        } else {
            bytes.push(ch as u8);
        }
    }
    Some((decode_pdf_bytes(&bytes), end_idx))
}

fn parse_pdf_hex_string(s: &str) -> Option<(String, usize)> {
    let close = s.find('>')?;
    let hex_body: String = s[1..close]
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .collect();
    let mut bytes = Vec::with_capacity(hex_body.len().div_ceil(2));
    let mut i = 0usize;
    while i < hex_body.len() {
        let pair = if i + 2 <= hex_body.len() {
            &hex_body[i..i + 2]
        } else {
            &format!("{}0", &hex_body[i..])
        };
        if let Ok(b) = u8::from_str_radix(pair, 16) {
            bytes.push(b);
        }
        i += 2;
    }
    Some((decode_pdf_bytes(&bytes), close + 1))
}

fn decode_pdf_bytes(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let even = rest.len() & !1;
        let units: Vec<u16> = rest[..even]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let even = rest.len() & !1;
        let units: Vec<u16> = rest[..even]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    match std::str::from_utf8(bytes) {
        Ok(utf8) => utf8.to_string(),
        Err(_) => latin1_to_string(bytes),
    }
}

/// Finds the closing `>` byte offset of an XML/HTML tag starting at `s`, ignoring `>` inside
/// single- or double-quoted attribute values.
pub fn find_xml_tag_end(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut quote: Option<u8> = None;
    for (idx, &b) in bytes.iter().enumerate() {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(idx),
            None => {}
        }
    }
    None
}

/// Decodes XML/HTML character entities (`&amp;`, `&lt;`, `&gt;`, `&quot;`, `&apos;`, `&nbsp;`,
/// `&#NNN;`, and `&#xHHHH;`) in strict linear `O(N)` time by bounding entity lookahead to 16 bytes.
pub fn decode_xml_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;

    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after_amp = &rest[amp + 1..];
        let win_len = after_amp.len().min(17);
        let Some(semi) = after_amp.as_bytes()[..win_len]
            .iter()
            .position(|&b| b == b';')
        else {
            out.push('&');
            rest = after_amp;
            continue;
        };
        if semi > 16 {
            out.push('&');
            rest = after_amp;
            continue;
        }
        let entity = &after_amp[..semi];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                u32::from_str_radix(&entity[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
            }
            _ if entity.starts_with('#') => {
                entity[1..].parse::<u32>().ok().and_then(char::from_u32)
            }
            _ => None,
        };
        if let Some(ch) = decoded {
            out.push(ch);
            rest = &after_amp[semi + 1..];
        } else {
            out.push('&');
            rest = after_amp;
        }
    }
    out.push_str(rest);
    out
}

/// Extracts inner decoded text of all XML elements matching `local_tag` (ignoring namespace prefix)
/// in a single linear `O(N)` pass, accepting whitespace before `>` in closing tags.
pub fn extract_xml_tag_texts(xml: &str, local_tag: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cursor = 0usize;
    let mut depth = 0usize;
    let mut current_buf = String::new();

    while let Some(lt_rel) = xml[cursor..].find('<') {
        let lt = cursor + lt_rel;
        if depth > 0 && lt > cursor {
            current_buf.push_str(&xml[cursor..lt]);
        }
        if xml[lt..].starts_with("<!--") {
            match xml[lt + 4..].find("-->") {
                Some(end_c) => {
                    cursor = lt + 4 + end_c + 3;
                    continue;
                }
                None => break,
            }
        }
        let Some(gt_rel) = find_xml_tag_end(&xml[lt..]) else {
            break;
        };
        let gt = lt + gt_rel;
        let raw_tag = xml[lt + 1..gt].trim();
        if raw_tag.starts_with('!') || raw_tag.starts_with('?') {
            cursor = gt + 1;
            continue;
        }
        let is_closing = raw_tag.starts_with('/');
        let is_self_closing = !is_closing && raw_tag.ends_with('/');
        let clean = raw_tag.trim_start_matches('/').trim_end_matches('/').trim();
        let full_name = clean.split_whitespace().next().unwrap_or("");
        let local = full_name.rsplit(':').next().unwrap_or(full_name);

        if local.eq_ignore_ascii_case(local_tag) && !is_self_closing {
            if is_closing {
                if depth > 0 {
                    depth -= 1;
                    if depth == 0 {
                        let decoded = decode_xml_entities(current_buf.trim());
                        if !decoded.is_empty() {
                            out.push(decoded);
                        }
                        current_buf.clear();
                    }
                }
            } else {
                depth += 1;
                if depth == 1 {
                    current_buf.clear();
                }
            }
        }
        cursor = gt + 1;
    }
    out
}

/// Extracts an attribute value by local or prefixed attribute name from an opening XML tag header.
pub fn extract_xml_attr(tag_header: &str, target_local_attr: &str) -> Option<String> {
    let mut rest = tag_header;
    while let Some(eq) = rest.find('=') {
        let before = rest[..eq].trim_end();
        let attr_name = before
            .rsplit(|c: char| c.is_whitespace())
            .next()
            .unwrap_or("");
        let local = attr_name.rsplit(':').next().unwrap_or(attr_name);
        let after_eq = rest[eq + 1..].trim_start();
        let quote = after_eq.chars().next()?;
        if quote == '"' || quote == '\'' {
            let val_rest = &after_eq[1..];
            let close = val_rest.find(quote)?;
            if local.eq_ignore_ascii_case(target_local_attr)
                || attr_name.eq_ignore_ascii_case(target_local_attr)
            {
                return Some(decode_xml_entities(&val_rest[..close]));
            }
            rest = &val_rest[close + 1..];
        } else {
            rest = after_eq;
        }
    }
    None
}

/// Strips XML tags while preserving decoded text content and respecting quoted attributes.
pub fn strip_inner_xml_tags(fragment: &str) -> String {
    let mut out = String::with_capacity(fragment.len());
    let mut in_tag = false;
    let mut quote: Option<char> = None;
    for ch in fragment.chars() {
        if !in_tag {
            if ch == '<' {
                in_tag = true;
                quote = None;
            } else {
                out.push(ch);
            }
        } else {
            match quote {
                Some(q) if ch == q => quote = None,
                Some(_) => {}
                None if ch == '"' || ch == '\'' => quote = Some(ch),
                None if ch == '>' => in_tag = false,
                None => {}
            }
        }
    }
    out
}

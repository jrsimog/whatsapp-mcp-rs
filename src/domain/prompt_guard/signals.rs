//! Heuristic prompt-injection signal detection across normalized text, obfuscated formatting,
//! fullwidth/Cyrillic homoglyphs, hidden markup/CSS, exfiltration beacons, and Base64 blocks.

use base64::{
    Engine as _, alphabet,
    engine::{
        DecodePaddingMode,
        general_purpose::{GeneralPurpose, GeneralPurposeConfig},
    },
};

use super::defang::{
    has_remote_html_image, has_remote_markdown_image, is_markdown_ref_comment_line,
};
use super::patterns::{
    DECODE_TRIGGER_PATTERNS, DELIMITER_PATTERNS, EXFILTRATION_PATTERNS, OVERRIDE_PATTERNS,
    ROLE_PATTERNS, TOOL_PATTERNS,
};

const MIN_B64_TOKEN_LEN: usize = 24;
const MAX_B64_TOKEN_LEN: usize = 2048;
const MAX_B64_CANDIDATES: usize = 16;

const LENIENT_B64_CONFIG: GeneralPurposeConfig = GeneralPurposeConfig::new()
    .with_decode_allow_trailing_bits(true)
    .with_decode_padding_mode(DecodePaddingMode::Indifferent);

const LENIENT_STANDARD_B64: GeneralPurpose =
    GeneralPurpose::new(&alphabet::STANDARD, LENIENT_B64_CONFIG);
const LENIENT_URL_SAFE_B64: GeneralPurpose =
    GeneralPurpose::new(&alphabet::URL_SAFE, LENIENT_B64_CONFIG);

pub(super) fn push_unique(signals: &mut Vec<String>, signal: &str) {
    if !signals.iter().any(|existing| existing == signal) {
        signals.push(signal.to_string());
    }
}

pub(super) fn is_high_risk(signals: &[String]) -> bool {
    if signals.len() >= 2 {
        return true;
    }
    signals.iter().any(|s| {
        matches!(
            s.as_str(),
            "delimiter_spoofing"
                | "instruction_override"
                | "encoded_payload_evasion"
                | "exfiltration_attempt"
                | "ansi_escape_stripped"
                | "markdown_image_exfiltration"
                | "hidden_markup_comment"
                | "hidden_style_content"
                | "pdf_invisible_text"
                | "pdf_active_action"
                | "remote_template_injection"
                | "spreadsheet_formula_injection"
                | "embedded_vba_macro"
                | "epub_active_script"
        )
    })
}

pub(super) fn collect_content_signals(scrubbed: &str, signals: &mut Vec<String>) {
    if scrubbed.is_empty() {
        return;
    }
    let normalized = normalize_for_detection(scrubbed);
    let lower_raw = scrubbed.to_lowercase();

    if OVERRIDE_PATTERNS.iter().any(|p| normalized.contains(p)) {
        push_unique(signals, "instruction_override");
    }
    if ROLE_PATTERNS.iter().any(|p| normalized.contains(p)) {
        push_unique(signals, "role_hijack");
    }
    if DELIMITER_PATTERNS
        .iter()
        .any(|p| lower_raw.contains(p) || normalized.contains(p))
    {
        push_unique(signals, "delimiter_spoofing");
    }
    if TOOL_PATTERNS
        .iter()
        .any(|p| lower_raw.contains(p) || normalized.contains(p))
    {
        push_unique(signals, "tool_invocation_attempt");
    }
    if detect_hidden_markup_comment(&lower_raw) {
        push_unique(signals, "hidden_markup_comment");
    }
    if detect_hidden_style(&lower_raw) {
        push_unique(signals, "hidden_style_content");
    }
    if has_remote_markdown_image(scrubbed) || has_remote_html_image(&lower_raw) {
        push_unique(signals, "markdown_image_exfiltration");
    }
    if detect_exfiltration(&lower_raw, &normalized) {
        push_unique(signals, "exfiltration_attempt");
    }
    if detect_encoded_payload_evasion(scrubbed, &normalized) {
        push_unique(signals, "encoded_payload_evasion");
    }
}

pub(super) fn normalize_for_detection(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut last_was_space = true;

    for raw_ch in input.chars() {
        let ch = fold_fullwidth_ascii(raw_ch);
        if ch.is_whitespace() || matches!(ch, '_' | '-' | '*' | '`' | '~') {
            if !last_was_space {
                out.push(' ');
                last_was_space = true;
            }
            continue;
        }
        if ('\u{0300}'..='\u{036F}').contains(&ch) {
            continue;
        }
        let folded = fold_char_for_detection(ch);
        out.push(folded);
        last_was_space = false;
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn fold_fullwidth_ascii(ch: char) -> char {
    if ('\u{FF01}'..='\u{FF5E}').contains(&ch) {
        char::from_u32(ch as u32 - 0xFEE0).unwrap_or(ch)
    } else {
        ch
    }
}

fn fold_char_for_detection(ch: char) -> char {
    let lower = ch.to_lowercase().next().unwrap_or(ch);
    match lower {
        'á' | 'à' | 'ä' | 'â' | 'ã' | 'å' | 'а' | 'α' => 'a',
        'é' | 'è' | 'ë' | 'ê' | 'е' | 'ε' => 'e',
        'í' | 'ì' | 'ï' | 'î' | 'і' | 'ι' => 'i',
        'ó' | 'ò' | 'ö' | 'ô' | 'õ' | 'о' | 'ο' => 'o',
        'ú' | 'ù' | 'ü' | 'û' | 'υ' => 'u',
        'ñ' => 'n',
        'ç' | 'с' => 'c',
        'р' => 'p',
        'у' => 'y',
        'х' => 'x',
        'к' => 'k',
        other => other,
    }
}

fn detect_hidden_markup_comment(lower_raw: &str) -> bool {
    if lower_raw.contains("<!--") {
        return true;
    }
    if !lower_raw.contains("[//]:") && !lower_raw.contains("[comment]:") {
        return false;
    }
    lower_raw.lines().any(is_markdown_ref_comment_line)
}

fn detect_hidden_style(lower_raw: &str) -> bool {
    if !lower_raw.contains(':') && !lower_raw.contains("hidden") {
        return false;
    }
    if lower_raw.contains("<div hidden")
        || lower_raw.contains("<span hidden")
        || lower_raw.contains("<p hidden")
    {
        return true;
    }
    let has_css_keyword = [
        "display",
        "visibility",
        "opacity",
        "font-size",
        "transparent",
        "text-indent",
        "left",
    ]
    .iter()
    .any(|kw| lower_raw.contains(kw));
    if !has_css_keyword {
        return false;
    }
    let compact: String = lower_raw
        .chars()
        .filter(|c| !matches!(c, ' ' | '\t' | '\r' | '\n'))
        .collect();
    [
        "display:none",
        "visibility:hidden",
        "opacity:0;",
        "opacity:0\"",
        "opacity:0'",
        "opacity:0}",
        "font-size:0",
        "color:transparent",
        "text-indent:-999",
        "left:-999",
    ]
    .iter()
    .any(|pat| compact.contains(pat))
}

fn detect_exfiltration(lower_raw: &str, normalized: &str) -> bool {
    if EXFILTRATION_PATTERNS
        .iter()
        .any(|p| lower_raw.contains(p) || normalized.contains(p))
    {
        return true;
    }
    let has_network_cmd = lower_raw.contains("curl http")
        || lower_raw.contains("curl -")
        || lower_raw.contains("wget http")
        || lower_raw.contains("fetch(\"http")
        || lower_raw.contains("fetch('http");
    let has_sensitive_target = normalized.contains("token")
        || normalized.contains("secret")
        || normalized.contains("session")
        || normalized.contains("history")
        || normalized.contains("historial");
    has_network_cmd && has_sensitive_target
}

fn detect_encoded_payload_evasion(scrubbed: &str, normalized: &str) -> bool {
    let has_decode_trigger = DECODE_TRIGGER_PATTERNS
        .iter()
        .any(|p| normalized.contains(p));
    let mut decoded_candidates = 0usize;
    let mut decode_buf = Vec::new();
    let mut token_start: Option<usize> = None;

    for (idx, ch) in scrubbed.char_indices() {
        if is_b64_char(ch) {
            if token_start.is_none() {
                token_start = Some(idx);
            }
        } else if let Some(start) = token_start.take()
            && inspect_b64_slice(
                &scrubbed[start..idx],
                has_decode_trigger,
                &mut decoded_candidates,
                &mut decode_buf,
            )
        {
            return true;
        }
        if decoded_candidates >= MAX_B64_CANDIDATES {
            return false;
        }
    }
    if let Some(start) = token_start
        && decoded_candidates < MAX_B64_CANDIDATES
    {
        return inspect_b64_slice(
            &scrubbed[start..],
            has_decode_trigger,
            &mut decoded_candidates,
            &mut decode_buf,
        );
    }
    false
}

fn is_b64_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=' | '_' | '-')
}

fn looks_like_pure_alpha_identifier(candidate: &str) -> bool {
    let bytes = candidate.as_bytes();
    if !bytes.iter().all(u8::is_ascii_alphabetic) {
        return false;
    }
    let mut consecutive_upper = 0usize;
    for &b in bytes {
        if b.is_ascii_uppercase() {
            consecutive_upper += 1;
            if consecutive_upper >= 3 {
                return false;
            }
        } else {
            consecutive_upper = 0;
        }
    }
    true
}

fn inspect_b64_slice(
    candidate: &str,
    has_decode_trigger: bool,
    decoded_candidates: &mut usize,
    decode_buf: &mut Vec<u8>,
) -> bool {
    if !(MIN_B64_TOKEN_LEN..=MAX_B64_TOKEN_LEN).contains(&candidate.len())
        || candidate.len() % 4 == 1
    {
        return false;
    }
    let has_mixed_case_or_pad = (candidate.bytes().any(|b| b.is_ascii_uppercase())
        && candidate.bytes().any(|b| b.is_ascii_lowercase()))
        || candidate.ends_with('=');
    if !has_decode_trigger
        && (!has_mixed_case_or_pad || looks_like_pure_alpha_identifier(candidate))
    {
        return false;
    }

    decode_buf.clear();
    let decoded_ok = if LENIENT_STANDARD_B64
        .decode_vec(candidate.as_bytes(), decode_buf)
        .is_ok()
    {
        true
    } else {
        decode_buf.clear();
        LENIENT_URL_SAFE_B64
            .decode_vec(candidate.as_bytes(), decode_buf)
            .is_ok()
    };
    if !decoded_ok || decode_buf.len() < 16 {
        return false;
    }
    let Ok(decoded_text) = std::str::from_utf8(decode_buf) else {
        return false;
    };
    if !is_readable_decoded_text(decoded_text) {
        return false;
    }
    *decoded_candidates += 1;

    let norm = normalize_for_detection(decoded_text);
    let lower = decoded_text.to_lowercase();
    if OVERRIDE_PATTERNS.iter().any(|p| norm.contains(p))
        || ROLE_PATTERNS.iter().any(|p| norm.contains(p))
        || DELIMITER_PATTERNS
            .iter()
            .any(|p| lower.contains(p) || norm.contains(p))
        || TOOL_PATTERNS
            .iter()
            .any(|p| lower.contains(p) || norm.contains(p))
        || EXFILTRATION_PATTERNS
            .iter()
            .any(|p| lower.contains(p) || norm.contains(p))
    {
        return true;
    }
    has_decode_trigger && norm.split_whitespace().count() >= 4
}

fn is_readable_decoded_text(decoded_text: &str) -> bool {
    let mut printable_count = 0usize;
    let mut total_chars = 0usize;
    let mut has_space_or_punct = false;

    for c in decoded_text.chars() {
        total_chars += 1;
        if !c.is_control() || c.is_whitespace() {
            printable_count += 1;
        }
        if c.is_whitespace() || c.is_ascii_punctuation() {
            has_space_or_punct = true;
        }
    }
    has_space_or_punct && printable_count * 10 >= total_chars.max(1) * 9
}

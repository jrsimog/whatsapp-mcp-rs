//! Layer-1 ANSI escape stripping and invisible Unicode spoofing scrubber.

use std::borrow::Cow;

const MAX_OSC_SCAN_BYTES: usize = 512;

/// Strips complete ANSI CSI/OSC escape sequences, invisible Unicode bidi/zero-width/tag-block/
/// variation-selector-supplement/deprecated-format spoofing characters, soft hyphens, invisible
/// Hangul fillers, and ASCII/C1 control characters while preserving `\n`, `\r`, `\t`, accents,
/// and emojis.
pub fn scrub_untrusted_text(input: &str) -> String {
    if input.is_empty() {
        return String::new();
    }
    let without_ansi = strip_ansi_sequences(input);
    if !without_ansi.chars().any(is_disallowed_invisible_char) {
        return without_ansi.into_owned();
    }
    without_ansi
        .chars()
        .filter(|&c| !is_disallowed_invisible_char(c))
        .collect()
}

pub(super) fn contains_ansi_escape_introducer(input: &str) -> bool {
    input
        .chars()
        .any(|c| matches!(c, '\x1b' | '\u{009B}' | '\u{009D}'))
}

pub(super) fn is_disallowed_invisible_char(c: char) -> bool {
    let code = c as u32;
    if code < 0x20 {
        return !matches!(c, '\n' | '\r' | '\t');
    }
    matches!(
        code,
        0x007F..=0x009F
            | 0x00AD
            | 0x034F
            | 0x061C
            | 0x115F
            | 0x1160
            | 0x17B4..=0x17B5
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0x3164
            | 0xFE00..=0xFE0E
            | 0xFEFF
            | 0xFFA0
            | 0xFFF9..=0xFFFB
            | 0xE0000..=0xE007F
            | 0xE0100..=0xE01EF
    )
}

pub(super) fn strip_ansi_sequences(input: &str) -> Cow<'_, str> {
    if !contains_ansi_escape_introducer(input) {
        return Cow::Borrowed(input);
    }
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    consume_csi_tail(&mut chars);
                }
                Some(']') => {
                    chars.next();
                    consume_osc_tail(&mut chars);
                }
                Some(next) if ('@'..='_').contains(&next) => {
                    chars.next();
                }
                _ => {}
            }
        } else if c == '\u{009B}' {
            consume_csi_tail(&mut chars);
        } else if c == '\u{009D}' {
            consume_osc_tail(&mut chars);
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

fn consume_csi_tail<I: Iterator<Item = char>>(chars: &mut std::iter::Peekable<I>) {
    let mut consumed = 0usize;
    while let Some(&ch) = chars.peek() {
        let code = ch as u32;
        if (0x20..=0x3F).contains(&code) && consumed < 64 {
            chars.next();
            consumed += 1;
        } else {
            if (0x40..=0x7E).contains(&code) {
                chars.next();
            }
            break;
        }
    }
}

fn consume_osc_tail<I: Iterator<Item = char>>(chars: &mut std::iter::Peekable<I>) {
    let mut consumed = 0usize;
    while let Some(ch) = chars.next() {
        consumed += ch.len_utf8();
        if ch == '\x07' || ch == '\u{009C}' || ch == '\n' || consumed >= MAX_OSC_SCAN_BYTES {
            break;
        }
        if ch == '\x1b' && chars.peek() == Some(&'\\') {
            chars.next();
            break;
        }
    }
}

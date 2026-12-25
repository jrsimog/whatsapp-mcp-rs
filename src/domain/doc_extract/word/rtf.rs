use serde_json::json;

use super::{WordExtraction, push_unique};
use crate::domain::doc_extract::ExtractedDocument;
use crate::error::{AppError, AppResult};

const MAX_RTF_BYTES: usize = 8 * 1024 * 1024;
const MAX_RTF_DEPTH: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq)]
enum RtfGroupKind {
    Normal,
    PendingStar,
    Skip,
    Annotation,
    FieldInstr,
}

#[derive(Clone, Copy)]
struct RtfGroupState {
    kind: RtfGroupKind,
    hidden: bool,
    uc_skip: usize,
}

impl Default for RtfGroupState {
    fn default() -> Self {
        Self {
            kind: RtfGroupKind::Normal,
            hidden: false,
            uc_skip: 1,
        }
    }
}

struct RtfParser {
    out: String,
    hidden_buf: String,
    ann_buf: String,
    fld_buf: String,
    hidden_runs: usize,
    comments_count: usize,
    dangerous_field: bool,
    stack: Vec<RtfGroupState>,
    pending_skip_chars: usize,
}

impl RtfParser {
    fn new() -> Self {
        Self {
            out: String::new(),
            hidden_buf: String::new(),
            ann_buf: String::new(),
            fld_buf: String::new(),
            hidden_runs: 0,
            comments_count: 0,
            dangerous_field: false,
            stack: vec![RtfGroupState::default()],
            pending_skip_chars: 0,
        }
    }

    fn parse(&mut self, data: &[u8]) {
        let mut i = 0usize;
        let n = data.len();

        while i < n {
            match data[i] {
                b'{' => {
                    self.flush_buffers();
                    let current = self.stack.last().copied().unwrap_or_default();
                    let mut child = current;
                    if data.get(i + 1..i + 3) == Some(b"\\*") {
                        child.kind = RtfGroupKind::PendingStar;
                        i += 3;
                    } else {
                        i += 1;
                    }
                    if self.stack.len() < MAX_RTF_DEPTH {
                        self.stack.push(child);
                    }
                }
                b'}' => {
                    self.flush_buffers();
                    if self.stack.len() > 1 {
                        let _ = self.stack.pop();
                    }
                    i += 1;
                }
                b'\\' => i = self.handle_backslash(data, i + 1),
                b'\r' | b'\n' => i += 1,
                b => {
                    self.emit_byte_char(char::from(b));
                    i += 1;
                }
            }
        }
        self.flush_buffers();
    }

    fn handle_backslash(&mut self, data: &[u8], mut i: usize) -> usize {
        let n = data.len();
        if i >= n {
            return n;
        }
        let next = data[i];
        if matches!(next, b'\\' | b'{' | b'}') {
            self.emit_byte_char(next as char);
            return i + 1;
        }
        if next == b'\'' && i + 2 < n {
            let hex_str = std::str::from_utf8(&data[i + 1..i + 3]).unwrap_or("");
            if let Ok(code) = u8::from_str_radix(hex_str, 16) {
                self.emit_byte_char(char::from(code));
            }
            return i + 3;
        }
        if next == b'~' {
            self.push_char(' ');
            return i + 1;
        }
        if !next.is_ascii_alphabetic() {
            return i + 1;
        }

        let word_start = i;
        while i < n && data[i].is_ascii_alphabetic() {
            i += 1;
        }
        let word = std::str::from_utf8(&data[word_start..i]).unwrap_or("");

        let num_start = i;
        if i < n && (data[i] == b'-' || data[i].is_ascii_digit()) {
            i += 1;
            while i < n && data[i].is_ascii_digit() {
                i += 1;
            }
        }
        let param: Option<i32> = if i > num_start {
            std::str::from_utf8(&data[num_start..i])
                .ok()
                .and_then(|s| s.parse::<i32>().ok())
        } else {
            None
        };
        if i < n && data[i] == b' ' {
            i += 1;
        }

        self.apply_control_word(word, param);
        i
    }

    fn apply_control_word(&mut self, word: &str, param: Option<i32>) {
        if let Some(top) = self.stack.last_mut()
            && top.kind == RtfGroupKind::PendingStar
        {
            top.kind = match word {
                "annotation" => RtfGroupKind::Annotation,
                "fldinst" => RtfGroupKind::FieldInstr,
                _ => RtfGroupKind::Skip,
            };
            return;
        }
        match word {
            "annotation" => {
                if let Some(top) = self.stack.last_mut() {
                    top.kind = RtfGroupKind::Annotation;
                }
            }
            "fldinst" => {
                if let Some(top) = self.stack.last_mut() {
                    top.kind = RtfGroupKind::FieldInstr;
                }
            }
            "fonttbl" | "colortbl" | "stylesheet" | "pict" | "object" => {
                if let Some(top) = self.stack.last_mut() {
                    top.kind = RtfGroupKind::Skip;
                }
            }
            "par" | "line" => {
                self.flush_hidden();
                if self
                    .stack
                    .last()
                    .is_some_and(|s| s.kind == RtfGroupKind::Normal)
                {
                    self.out.push('\n');
                }
            }
            "tab" => self.push_char('\t'),
            "v" => {
                self.flush_hidden();
                if let Some(top) = self.stack.last_mut() {
                    top.hidden = param.unwrap_or(1) != 0;
                }
            }
            "plain" => {
                self.flush_hidden();
                if let Some(top) = self.stack.last_mut() {
                    top.hidden = false;
                }
            }
            "uc" => {
                if let (Some(top), Some(cnt)) = (self.stack.last_mut(), param) {
                    top.uc_skip = usize::try_from(cnt.max(0)).unwrap_or(1);
                }
            }
            "u" => self.emit_unicode(param),
            _ => {}
        }
    }

    fn emit_unicode(&mut self, param: Option<i32>) {
        let Some(code) = param else {
            return;
        };
        if (-32_768..=65_535).contains(&code) {
            let unit = if code < 0 {
                u16::try_from(code + 65_536).ok()
            } else {
                u16::try_from(code).ok()
            };
            if let Some(u) = unit
                && let Some(ch) = char::from_u32(u32::from(u))
            {
                self.push_char(ch);
            }
        }
        self.pending_skip_chars = self.stack.last().map_or(1, |s| s.uc_skip);
    }

    fn emit_byte_char(&mut self, ch: char) {
        if self.pending_skip_chars > 0 {
            self.pending_skip_chars -= 1;
            return;
        }
        self.push_char(ch);
    }

    fn push_char(&mut self, ch: char) {
        let Some(st) = self.stack.last().copied() else {
            return;
        };
        match st.kind {
            RtfGroupKind::Skip | RtfGroupKind::PendingStar => {}
            RtfGroupKind::Annotation => self.ann_buf.push(ch),
            RtfGroupKind::FieldInstr => self.fld_buf.push(ch),
            RtfGroupKind::Normal if st.hidden => self.hidden_buf.push(ch),
            RtfGroupKind::Normal => self.out.push(ch),
        }
    }

    fn flush_buffers(&mut self) {
        self.flush_hidden();
        let ann = self.ann_buf.trim();
        if !ann.is_empty() {
            self.comments_count += 1;
            self.out.push_str(&format!("[RTF_COMMENT: {ann}]"));
        }
        self.ann_buf.clear();

        let fld = self.fld_buf.trim();
        if !fld.is_empty() {
            let upper = fld.to_ascii_uppercase();
            if upper.contains("DDE")
                || upper.contains("DDEAUTO")
                || (upper.contains("INCLUDEPICTURE") && upper.contains("HTTP"))
            {
                self.dangerous_field = true;
            }
            self.out.push_str(&format!("[RTF_FIELD: {fld}]"));
        }
        self.fld_buf.clear();
    }

    fn flush_hidden(&mut self) {
        let trimmed = self.hidden_buf.trim();
        if !trimmed.is_empty() {
            self.hidden_runs += 1;
            self.out.push_str(&format!("[HIDDEN_RTF_TEXT: {trimmed}]"));
        }
        self.hidden_buf.clear();
    }
}

pub(super) fn extract_rtf(bytes: &[u8]) -> AppResult<WordExtraction> {
    let slice = if bytes.len() > MAX_RTF_BYTES {
        &bytes[..MAX_RTF_BYTES]
    } else {
        bytes
    };
    let start = slice
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(slice.len());
    let trimmed_start = &slice[start..];
    if !trimmed_start.starts_with(b"{\\rtf") {
        return Err(AppError::Validation(
            "file does not carry a valid {\\rtf header".to_string(),
        ));
    }

    let mut parser = RtfParser::new();
    parser.parse(trimmed_start);

    let mut signals = Vec::new();
    if parser.hidden_runs > 0 {
        push_unique(&mut signals, "hidden_document_text");
    }
    if parser.dangerous_field {
        push_unique(&mut signals, "remote_template_injection");
    }

    Ok(WordExtraction {
        doc: ExtractedDocument {
            source_kind: "word",
            raw_text: parser.out.trim().to_string(),
            metadata: json!({
                "format": "rtf",
                "hidden_runs_count": parser.hidden_runs,
                "comments_count": parser.comments_count,
                "dangerous_field_detected": parser.dangerous_field,
            }),
            note: None,
        },
        signals,
    })
}

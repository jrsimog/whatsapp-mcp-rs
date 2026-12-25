use std::collections::HashMap;

use serde_json::json;

use super::{
    MAX_ROWS_PER_SHEET, SpreadsheetExtraction, is_suspicious_cell_formula_prefix,
    is_suspicious_spreadsheet_formula, push_unique,
};
use crate::domain::doc_extract::ExtractedDocument;
use crate::domain::doc_extract::zip_xml::{
    BoundedZipArchive, MAX_SINGLE_ENTRY_UNCOMPRESSED, decode_xml_entities, extract_xml_attr,
    find_xml_tag_end, resolve_zip_relative_path,
};
use crate::error::AppResult;

const MAX_SHARED_STRINGS: usize = 65_536;
const MAX_SHEETS: usize = 32;
const MAX_WORKBOOK_TEXT_BYTES: usize = 128 * 1024;
const MAX_CELL_TEXT_BYTES: usize = 16_384;

#[derive(Debug, Clone)]
struct SheetDescriptor {
    name: String,
    path: String,
    visibility: String,
}

impl SheetDescriptor {
    fn is_hidden(&self) -> bool {
        !self.visibility.eq_ignore_ascii_case("visible")
    }
}

pub(super) fn extract_xlsx(bytes: &[u8]) -> AppResult<SpreadsheetExtraction> {
    let mut zip = BoundedZipArchive::parse(bytes)?;
    let shared_strings = if zip.contains("xl/sharedStrings.xml") {
        let xml = zip.read_entry_string("xl/sharedStrings.xml", MAX_SINGLE_ENTRY_UNCOMPRESSED)?;
        parse_xlsx_shared_strings(&xml)
    } else {
        Vec::new()
    };

    let mut sheets = resolve_xlsx_sheets(&mut zip)?;
    let total_sheets = sheets.len();
    let mut signals = Vec::new();
    let hidden_sheets = sheets.iter().filter(|s| s.is_hidden()).count();
    if hidden_sheets > 0 {
        push_unique(&mut signals, "hidden_spreadsheet_content");
    }

    sheets.sort_by_key(|s| !s.is_hidden());
    let mut sections = Vec::new();
    let mut suspicious_formulas = 0usize;
    let mut total_rows = 0usize;
    let mut remaining_bytes = MAX_WORKBOOK_TEXT_BYTES;

    for sheet in sheets.iter().take(MAX_SHEETS) {
        if remaining_bytes == 0 {
            break;
        }
        if !zip.contains(&sheet.path) {
            continue;
        }
        let header = if sheet.is_hidden() {
            format!("[HIDDEN_SHEET ({}): {}]", sheet.visibility, sheet.name)
        } else {
            format!("[Sheet: {}]", sheet.name)
        };
        let xml = zip.read_entry_string(&sheet.path, MAX_SINGLE_ENTRY_UNCOMPRESSED)?;
        let (rows_text, row_count, bad_formulas) =
            parse_xlsx_worksheet(&xml, &shared_strings, &mut remaining_bytes);
        total_rows += row_count;
        if bad_formulas > 0 {
            suspicious_formulas += bad_formulas;
            push_unique(&mut signals, "spreadsheet_formula_injection");
        }
        if !rows_text.trim().is_empty() || sheet.is_hidden() {
            remaining_bytes = remaining_bytes.saturating_sub(header.len().saturating_add(2));
            sections.push(format!("{header}\n{}", rows_text.trim()));
        }
    }

    let comments_count = collect_xlsx_comments(&mut zip, &mut sections, &mut remaining_bytes);
    let truncated = remaining_bytes == 0;
    Ok(SpreadsheetExtraction {
        doc: ExtractedDocument {
            source_kind: "spreadsheet",
            raw_text: sections.join("\n\n"),
            metadata: json!({
                "format": "xlsx",
                "sheets_count": total_sheets,
                "hidden_sheets_count": hidden_sheets,
                "rows_extracted": total_rows,
                "comments_count": comments_count,
                "suspicious_formulas_count": suspicious_formulas,
                "truncated": truncated,
            }),
            note: truncated.then(|| "spreadsheet text truncated at 128 KiB budget".to_string()),
        },
        signals,
    })
}

fn collect_xlsx_comments(
    zip: &mut BoundedZipArchive<'_>,
    sections: &mut Vec<String>,
    remaining_bytes: &mut usize,
) -> usize {
    let mut count = 0usize;
    for entry in zip.entry_names() {
        if *remaining_bytes == 0 {
            break;
        }
        let is_comment = (entry.starts_with("xl/comments") && entry.ends_with(".xml"))
            || (entry.starts_with("xl/threadedComments/") && entry.ends_with(".xml"));
        if is_comment && let Ok(c_xml) = zip.read_entry_string(&entry, 512 * 1024) {
            for comment in collect_t_blocks(
                &c_xml,
                &["comment", "threadedComment"],
                usize::MAX,
                Some(remaining_bytes),
            ) {
                count += 1;
                sections.push(format!("[CELL_COMMENT: {comment}]"));
            }
        }
    }
    count
}

fn parse_xlsx_shared_strings(xml: &str) -> Vec<String> {
    collect_t_blocks(xml, &["si"], MAX_SHARED_STRINGS, None)
}

fn parse_xml_tag(raw: &str) -> (bool, bool, &str, &str) {
    let is_closing = raw.starts_with('/');
    let is_self_closing = !is_closing && raw.ends_with('/');
    let clean = raw.trim_start_matches('/').trim_end_matches('/').trim();
    let name = clean.split_whitespace().next().unwrap_or("");
    let local = name.rsplit(':').next().unwrap_or(name);
    (is_closing, is_self_closing, clean, local)
}

fn collect_t_blocks(
    xml: &str,
    containers: &[&str],
    max_items: usize,
    mut budget: Option<&mut usize>,
) -> Vec<String> {
    let mut list = Vec::new();
    let (mut in_box, mut in_t) = (false, false);
    let mut buf = String::new();
    let mut cursor = 0usize;
    let skip_empty = budget.is_some();

    while budget.as_deref().is_none_or(|b| *b > 0)
        && let Some(lt_rel) = xml[cursor..].find('<')
    {
        let lt = cursor + lt_rel;
        if in_box && in_t && lt > cursor {
            buf.push_str(&decode_xml_entities(&xml[cursor..lt]));
        }
        let Some(gt_rel) = find_xml_tag_end(&xml[lt..]) else {
            break;
        };
        let gt = lt + gt_rel;
        let (is_closing, is_self_closing, _, local) = parse_xml_tag(xml[lt + 1..gt].trim());
        if !is_closing && containers.contains(&local) && !is_self_closing {
            in_box = true;
            buf.clear();
        } else if is_closing && containers.contains(&local) && in_box {
            in_box = false;
            let text = if skip_empty { buf.trim() } else { buf.as_str() };
            if !skip_empty || !text.is_empty() {
                if let Some(rem) = budget.as_deref_mut() {
                    let cap = (*rem).min(MAX_CELL_TEXT_BYTES);
                    let cut = &text[..text.floor_char_boundary(cap)];
                    *rem = rem.saturating_sub(cut.len().saturating_add(17));
                    list.push(cut.to_string());
                } else {
                    list.push(std::mem::take(&mut buf));
                }
                if list.len() >= max_items {
                    break;
                }
            }
            buf.clear();
        } else if local == "t" {
            in_t = !is_closing && in_box && !is_self_closing;
        }
        cursor = gt + 1;
    }
    list
}

fn resolve_xlsx_sheets(zip: &mut BoundedZipArchive<'_>) -> AppResult<Vec<SheetDescriptor>> {
    let rel_map = parse_workbook_rels(zip);
    let mut descriptors = parse_workbook_sheet_tags(zip, &rel_map);
    append_unlisted_worksheets(zip, &mut descriptors);
    Ok(descriptors)
}

fn parse_workbook_rels(zip: &mut BoundedZipArchive<'_>) -> HashMap<String, String> {
    let mut rel_map = HashMap::new();
    let Ok(rels_xml) = zip.read_entry_string("xl/_rels/workbook.xml.rels", 256 * 1024) else {
        return rel_map;
    };
    let mut pos = 0usize;
    while let Some(rel) = rels_xml[pos..].find("<Relationship") {
        let start = pos + rel;
        let Some(end_rel) = find_xml_tag_end(&rels_xml[start..]) else {
            break;
        };
        let tag = &rels_xml[start + 1..start + end_rel];
        if let (Some(id), Some(target)) =
            (extract_xml_attr(tag, "Id"), extract_xml_attr(tag, "Target"))
        {
            rel_map.insert(id, resolve_zip_relative_path("xl", &target));
        }
        pos = start + end_rel + 1;
    }
    rel_map
}

fn parse_workbook_sheet_tags(
    zip: &mut BoundedZipArchive<'_>,
    rel_map: &HashMap<String, String>,
) -> Vec<SheetDescriptor> {
    let mut descriptors = Vec::new();
    let Ok(wb_xml) = zip.read_entry_string("xl/workbook.xml", 512 * 1024) else {
        return descriptors;
    };
    let mut pos = 0usize;
    let mut idx = 1usize;
    while let Some(rel) = wb_xml[pos..].find("<sheet") {
        let start = pos + rel;
        let after_kw = wb_xml[start + 6..].chars().next();
        if after_kw.is_some_and(|c| c.is_ascii_alphanumeric()) {
            pos = start + 6;
            continue;
        }
        let Some(end_rel) = find_xml_tag_end(&wb_xml[start..]) else {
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
    descriptors
}

fn append_unlisted_worksheets(zip: &BoundedZipArchive<'_>, descriptors: &mut Vec<SheetDescriptor>) {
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
        return;
    }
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

#[derive(Default)]
struct XlsxSheetState {
    rows_out: Vec<String>,
    current_row: Vec<String>,
    cell_type: String,
    val_buf: String,
    formula_buf: String,
    bad_formulas: usize,
    in_v: bool,
    in_f: bool,
    in_is: bool,
    in_is_t: bool,
}

fn parse_xlsx_worksheet(
    xml: &str,
    shared_strings: &[String],
    remaining_bytes: &mut usize,
) -> (String, usize, usize) {
    let mut state = XlsxSheetState::default();
    let mut cursor = 0usize;

    while let Some(lt_rel) = xml[cursor..].find('<') {
        let lt = cursor + lt_rel;
        if lt > cursor && (state.in_v || state.in_is_t || state.in_f) {
            let chunk = decode_xml_entities(&xml[cursor..lt]);
            if state.in_v || state.in_is_t {
                state.val_buf.push_str(&chunk);
            } else {
                state.formula_buf.push_str(&chunk);
            }
        }
        let Some(gt_rel) = find_xml_tag_end(&xml[lt..]) else {
            break;
        };
        let gt = lt + gt_rel;
        if !apply_xlsx_tag(
            xml[lt + 1..gt].trim(),
            shared_strings,
            &mut state,
            remaining_bytes,
        ) {
            break;
        }
        cursor = gt + 1;
    }
    if state.current_row.iter().any(|c| !c.trim().is_empty())
        && state.rows_out.len() < MAX_ROWS_PER_SHEET
    {
        state.rows_out.push(state.current_row.join("\t"));
    }

    let count = state.rows_out.len();
    (state.rows_out.join("\n"), count, state.bad_formulas)
}

fn apply_xlsx_tag(
    raw_tag: &str,
    shared_strings: &[String],
    st: &mut XlsxSheetState,
    remaining_bytes: &mut usize,
) -> bool {
    let (is_closing, is_self_closing, clean, local) = parse_xml_tag(raw_tag);

    match (is_closing, local) {
        (false, "row") => st.current_row.clear(),
        (true, "row") => {
            if st.current_row.iter().any(|c| !c.trim().is_empty()) {
                st.rows_out.push(st.current_row.join("\t"));
                if st.rows_out.len() >= MAX_ROWS_PER_SHEET {
                    return false;
                }
            }
            st.current_row.clear();
        }
        (false, "c") if !is_self_closing => {
            st.cell_type = extract_xml_attr(clean, "t").unwrap_or_default();
            st.val_buf.clear();
            st.formula_buf.clear();
        }
        (true, "c") => return flush_xlsx_cell(shared_strings, st, remaining_bytes),
        (false, "v") if !is_self_closing => st.in_v = true,
        (true, "v") => st.in_v = false,
        (false, "f") if !is_self_closing => st.in_f = true,
        (true, "f") => st.in_f = false,
        (false, "is") if !is_self_closing => st.in_is = true,
        (true, "is") => st.in_is = false,
        (false, "t") if st.in_is && !is_self_closing => st.in_is_t = true,
        (true, "t") if st.in_is_t => st.in_is_t = false,
        _ => {}
    }
    true
}

fn flush_xlsx_cell(
    shared_strings: &[String],
    st: &mut XlsxSheetState,
    remaining_bytes: &mut usize,
) -> bool {
    let resolved = if st.cell_type == "s" {
        st.val_buf
            .trim()
            .parse::<usize>()
            .ok()
            .and_then(|idx| shared_strings.get(idx))
            .map(String::as_str)
            .unwrap_or("")
    } else {
        st.val_buf.trim()
    };
    let f_trim = st.formula_buf.trim();
    if (!f_trim.is_empty() && is_suspicious_spreadsheet_formula(f_trim))
        || (!resolved.is_empty() && is_suspicious_cell_formula_prefix(resolved))
    {
        st.bad_formulas += 1;
    }
    if *remaining_bytes == 0 {
        st.val_buf.clear();
        st.formula_buf.clear();
        return false;
    }
    let slice_cap = (*remaining_bytes).min(MAX_CELL_TEXT_BYTES);
    let cell = if !f_trim.is_empty() {
        let v_cut = &resolved[..resolved.floor_char_boundary(slice_cap)];
        let f_cap = slice_cap.saturating_sub(v_cut.len().saturating_add(4));
        let f_cut = &f_trim[..f_trim.floor_char_boundary(f_cap)];
        if v_cut.is_empty() {
            format!("={f_cut}")
        } else {
            format!("{v_cut} [={f_cut}]")
        }
    } else {
        resolved[..resolved.floor_char_boundary(slice_cap)].to_string()
    };
    if !cell.is_empty() {
        *remaining_bytes = remaining_bytes.saturating_sub(cell.len().saturating_add(1));
        st.current_row.push(cell);
    }
    st.val_buf.clear();
    st.formula_buf.clear();
    *remaining_bytes > 0
}

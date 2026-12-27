use serde_json::json;

use super::{WordExtraction, collect_core_metadata_line, push_unique};
use crate::domain::doc_extract::ExtractedDocument;
use crate::domain::doc_extract::zip_xml::{
    BoundedZipArchive, MAX_SINGLE_ENTRY_UNCOMPRESSED, decode_xml_entities, extract_xml_attr,
    find_xml_tag_end,
};
use crate::error::AppResult;

pub(super) fn extract_odt(bytes: &[u8]) -> AppResult<WordExtraction> {
    let mut zip = BoundedZipArchive::parse(bytes)?;
    let mut sections = Vec::new();
    let mut signals = Vec::new();

    if zip.contains("meta.xml")
        && let Ok(meta_xml) = zip.read_entry_string("meta.xml", 256 * 1024)
    {
        let meta_line = collect_core_metadata_line(&meta_xml);
        if !meta_line.is_empty() {
            sections.push(format!("[ODT_METADATA: {meta_line}]"));
        }
    }

    let content_xml = zip.read_entry_string("content.xml", MAX_SINGLE_ENTRY_UNCOMPRESSED)?;
    let (body, hidden_blocks, anns) = parse_opendocument_text(&content_xml);
    let comments_count = anns.len();
    if !body.trim().is_empty() {
        sections.push(body.trim().to_string());
    }
    for ann in anns {
        sections.push(format!("[ODT_COMMENT: {ann}]"));
    }
    if hidden_blocks > 0 {
        push_unique(&mut signals, "hidden_document_text");
    }

    Ok(WordExtraction {
        doc: ExtractedDocument {
            source_kind: "word",
            raw_text: sections.join("\n\n"),
            metadata: json!({
                "format": "odt",
                "hidden_blocks_count": hidden_blocks,
                "comments_count": comments_count,
            }),
            note: None,
        },
        signals,
    })
}

fn parse_opendocument_text(xml: &str) -> (String, usize, Vec<String>) {
    let mut out = String::new();
    let mut hidden_blocks = 0usize;
    let mut annotations = Vec::new();
    let mut hidden_depth = 0usize;
    let mut annotation_depth = 0usize;
    let mut ann_buf = String::new();
    let mut cursor = 0usize;

    while let Some(lt_rel) = xml[cursor..].find('<') {
        let lt = cursor + lt_rel;
        if lt > cursor {
            let chunk = decode_xml_entities(&xml[cursor..lt]);
            if annotation_depth > 0 {
                ann_buf.push_str(&chunk);
            } else if hidden_depth > 0 {
                let t = chunk.trim();
                if !t.is_empty() {
                    out.push_str(&format!("[HIDDEN_ODT_TEXT: {t}]"));
                }
            } else {
                out.push_str(&chunk);
            }
        }
        let Some(gt_rel) = find_xml_tag_end(&xml[lt..]) else {
            break;
        };
        let gt = lt + gt_rel;
        let raw_tag = xml[lt + 1..gt].trim();
        let is_closing = raw_tag.starts_with('/');
        let is_self_closing = !is_closing && raw_tag.ends_with('/');
        let clean_tag = raw_tag.trim_start_matches('/').trim_end_matches('/').trim();
        let name = clean_tag.split_whitespace().next().unwrap_or("");
        let local = name.rsplit(':').next().unwrap_or(name);

        if !is_closing && !is_self_closing {
            if local == "annotation" {
                annotation_depth += 1;
                ann_buf.clear();
            } else if hidden_depth > 0 {
                hidden_depth += 1;
            } else if extract_xml_attr(clean_tag, "display").as_deref() == Some("none") {
                hidden_blocks += 1;
                hidden_depth = 1;
            }
        } else if is_closing {
            if local == "annotation" && annotation_depth > 0 {
                annotation_depth -= 1;
                if annotation_depth == 0 {
                    let trimmed = ann_buf.trim();
                    if !trimmed.is_empty() {
                        annotations.push(trimmed.to_string());
                    }
                    ann_buf.clear();
                }
            } else {
                hidden_depth = hidden_depth.saturating_sub(1);
            }
        }

        match (is_closing, local) {
            (false, "tab") => out.push('\t'),
            (false, "line-break") => out.push('\n'),
            (false, "s") => out.push(' '),
            (true, "p" | "h" | "table-row") if annotation_depth == 0 && !out.ends_with('\n') => {
                out.push('\n');
            }
            (true, "table-cell") if annotation_depth == 0 => out.push('\t'),
            _ => {}
        }
        cursor = gt + 1;
    }

    (out, hidden_blocks, annotations)
}

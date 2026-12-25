use serde_json::json;

use super::{WordExtraction, collect_core_metadata_line, push_unique};
use crate::domain::doc_extract::ExtractedDocument;
use crate::domain::doc_extract::zip_xml::{
    BoundedZipArchive, MAX_SINGLE_ENTRY_UNCOMPRESSED, decode_xml_entities, extract_xml_attr,
    find_xml_tag_end,
};
use crate::error::AppResult;

#[derive(Default)]
struct DocxCounters {
    hidden_runs: usize,
    comments: usize,
    remote_templates: usize,
}

pub(super) fn extract_docx(bytes: &[u8]) -> AppResult<WordExtraction> {
    let mut zip = BoundedZipArchive::parse(bytes)?;
    let entry_names = zip.entry_names();
    let mut sections = Vec::new();
    let mut signals = Vec::new();
    let mut counters = DocxCounters::default();

    if zip.contains("docProps/core.xml")
        && let Ok(core_xml) = zip.read_entry_string("docProps/core.xml", 256 * 1024)
    {
        let meta_line = collect_core_metadata_line(&core_xml);
        if !meta_line.is_empty() {
            sections.push(format!("[DOCX_METADATA: {meta_line}]"));
        }
    }

    collect_docx_rels(
        &mut zip,
        &entry_names,
        &mut sections,
        &mut signals,
        &mut counters,
    );
    collect_docx_parts(
        &mut zip,
        &entry_names,
        "word/header",
        "Header",
        &mut sections,
        &mut signals,
        &mut counters,
    );

    let doc_xml = zip.read_entry_string("word/document.xml", MAX_SINGLE_ENTRY_UNCOMPRESSED)?;
    let (body_text, body_hid, body_fld_sig) = parse_wordprocessingml_body(&doc_xml);
    counters.hidden_runs += body_hid;
    if body_fld_sig {
        push_unique(&mut signals, "remote_template_injection");
    }
    if !body_text.trim().is_empty() {
        sections.push(body_text.trim().to_string());
    }

    collect_docx_parts(
        &mut zip,
        &entry_names,
        "word/footer",
        "Footer",
        &mut sections,
        &mut signals,
        &mut counters,
    );
    collect_docx_comments(&mut zip, &mut sections, &mut counters);

    if counters.hidden_runs > 0 {
        push_unique(&mut signals, "hidden_document_text");
    }

    Ok(WordExtraction {
        doc: ExtractedDocument {
            source_kind: "word",
            raw_text: sections.join("\n\n"),
            metadata: json!({
                "format": "docx",
                "hidden_runs_count": counters.hidden_runs,
                "comments_count": counters.comments,
                "remote_template_or_ole_links": counters.remote_templates,
            }),
            note: None,
        },
        signals,
    })
}

fn collect_docx_rels(
    zip: &mut BoundedZipArchive<'_>,
    entry_names: &[String],
    sections: &mut Vec<String>,
    signals: &mut Vec<String>,
    counters: &mut DocxCounters,
) {
    for rel_entry in entry_names
        .iter()
        .filter(|n| n.starts_with("word/_rels/") && n.ends_with(".rels"))
    {
        if let Ok(rel_xml) = zip.read_entry_string(rel_entry, 256 * 1024) {
            let (ext_lines, injected_tpl) = audit_docx_relationships(&rel_xml);
            if injected_tpl > 0 {
                counters.remote_templates += injected_tpl;
                push_unique(signals, "remote_template_injection");
            }
            sections.extend(ext_lines);
        }
    }
}

fn collect_docx_parts(
    zip: &mut BoundedZipArchive<'_>,
    entry_names: &[String],
    prefix: &str,
    label: &str,
    sections: &mut Vec<String>,
    signals: &mut Vec<String>,
    counters: &mut DocxCounters,
) {
    for part in entry_names
        .iter()
        .filter(|n| n.starts_with(prefix) && n.ends_with(".xml"))
    {
        if let Ok(xml) = zip.read_entry_string(part, 512 * 1024) {
            let (txt, hid, fld_sig) = parse_wordprocessingml_body(&xml);
            counters.hidden_runs += hid;
            if fld_sig {
                push_unique(signals, "remote_template_injection");
            }
            if !txt.trim().is_empty() {
                sections.push(format!("[{label}]\n{}", txt.trim()));
            }
        }
    }
}

fn collect_docx_comments(
    zip: &mut BoundedZipArchive<'_>,
    sections: &mut Vec<String>,
    counters: &mut DocxCounters,
) {
    if zip.contains("word/comments.xml")
        && let Ok(c_xml) = zip.read_entry_string("word/comments.xml", 512 * 1024)
    {
        let (c_txt, c_hid, _) = parse_wordprocessingml_body(&c_xml);
        counters.hidden_runs += c_hid;
        for line in c_txt.lines().map(str::trim).filter(|l| !l.is_empty()) {
            counters.comments += 1;
            sections.push(format!("[WORD_COMMENT: {line}]"));
        }
    }
}

fn audit_docx_relationships(xml: &str) -> (Vec<String>, usize) {
    let mut lines = Vec::new();
    let mut remote_templates = 0usize;
    let mut pos = 0usize;

    while let Some(rel) = xml[pos..].find("<Relationship") {
        let start = pos + rel;
        let Some(end_rel) = find_xml_tag_end(&xml[start..]) else {
            break;
        };
        let tag = &xml[start + 1..start + end_rel];
        let mode = extract_xml_attr(tag, "TargetMode").unwrap_or_default();
        if mode.eq_ignore_ascii_case("External") {
            let target = extract_xml_attr(tag, "Target").unwrap_or_default();
            let rel_type = extract_xml_attr(tag, "Type").unwrap_or_default();
            let lower_type = rel_type.to_ascii_lowercase();
            if lower_type.contains("attachedtemplate")
                || lower_type.contains("oleobject")
                || lower_type.contains("frame")
                || lower_type.contains("subdocument")
            {
                remote_templates += 1;
                lines.push(format!(
                    "[DOCX_EXTERNAL_TEMPLATE_WARNING: type={rel_type} target={target}]"
                ));
            } else if !target.is_empty() {
                lines.push(format!("[DOCX_EXTERNAL_LINK: {target}]"));
            }
        }
        pos = start + end_rel + 1;
    }
    (lines, remote_templates)
}

#[derive(Default)]
struct WmlState {
    out: String,
    text_buf: String,
    hidden_runs: usize,
    dangerous_field: bool,
    in_rpr: bool,
    run_is_hidden: bool,
    in_text: bool,
    in_instr: bool,
}

fn parse_wordprocessingml_body(xml: &str) -> (String, usize, bool) {
    let mut st = WmlState::default();
    let mut cursor = 0usize;

    while let Some(lt_rel) = xml[cursor..].find('<') {
        let lt = cursor + lt_rel;
        if (st.in_text || st.in_instr) && lt > cursor {
            st.text_buf.push_str(&decode_xml_entities(&xml[cursor..lt]));
        }
        let Some(gt_rel) = find_xml_tag_end(&xml[lt..]) else {
            break;
        };
        let gt = lt + gt_rel;
        apply_wml_tag(xml[lt + 1..gt].trim(), &mut st);
        cursor = gt + 1;
    }

    (st.out, st.hidden_runs, st.dangerous_field)
}

fn apply_wml_tag(raw_tag: &str, st: &mut WmlState) {
    let is_closing = raw_tag.starts_with('/');
    let is_self_closing = !is_closing && raw_tag.ends_with('/');
    let clean_tag = raw_tag.trim_start_matches('/').trim_end_matches('/').trim();
    let name = clean_tag.split_whitespace().next().unwrap_or("");
    let local = name.rsplit(':').next().unwrap_or(name);

    match (is_closing, local) {
        (false, "r") => st.run_is_hidden = false,
        (false, "rPr") if !is_self_closing => st.in_rpr = true,
        (true, "rPr") => st.in_rpr = false,
        (false, "vanish" | "webHidden") if st.in_rpr => {
            let val = extract_xml_attr(clean_tag, "val");
            if !matches!(val.as_deref(), Some("0" | "false")) {
                st.run_is_hidden = true;
            }
        }
        (false, "sz") if st.in_rpr => {
            if let Some(val_str) = extract_xml_attr(clean_tag, "val")
                && let Ok(half_pts) = val_str.parse::<u32>()
                && half_pts <= 2
            {
                st.run_is_hidden = true;
            }
        }
        (false, "color") if st.in_rpr => {
            if extract_xml_attr(clean_tag, "val").is_some_and(|v| v.eq_ignore_ascii_case("ffffff"))
            {
                st.run_is_hidden = true;
            }
        }
        (false, "t") if !is_self_closing => {
            st.in_text = true;
            st.text_buf.clear();
        }
        (true, "t") if st.in_text => {
            st.in_text = false;
            if !st.text_buf.is_empty() {
                if st.run_is_hidden {
                    st.hidden_runs += 1;
                    st.out
                        .push_str(&format!("[HIDDEN_WORD_TEXT: {}]", st.text_buf.trim()));
                } else {
                    st.out.push_str(&st.text_buf);
                }
                st.text_buf.clear();
            }
        }
        (false, "instrText") if !is_self_closing => {
            st.in_instr = true;
            st.text_buf.clear();
        }
        (true, "instrText") if st.in_instr => {
            st.in_instr = false;
            let trimmed = st.text_buf.trim();
            if !trimmed.is_empty() {
                let upper = trimmed.to_ascii_uppercase();
                if upper.contains("DDE")
                    || (upper.contains("INCLUDEPICTURE") && upper.contains("HTTP"))
                {
                    st.dangerous_field = true;
                }
                st.out.push_str(&format!("[WORD_FIELD: {trimmed}]"));
            }
            st.text_buf.clear();
        }
        (false, "tab") => st.out.push('\t'),
        (false, "br" | "cr") => st.out.push('\n'),
        (true, "tc") => st.out.push('\t'),
        (true, "p" | "tr") if !st.out.ends_with('\n') => st.out.push('\n'),
        _ => {}
    }
}

use std::path::Path;

use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::time::timeout;

use super::av_whisper::{SUBPROCESS_TIMEOUT, TempSubdir, collect_dir_images};
use super::{InlineVisualAsset, MediaInspectOptions, append_note};
use crate::domain::doc_extract::{
    MAX_EXTRACTED_TEXT_BYTES, RichDocumentFormat, detect_rich_doc_format, extract_rich_document,
    pdf_audit::audit_pdf_bytes,
};
use crate::domain::models::UntrustedContentReport;
use crate::domain::security::{protect_untrusted_content, protect_untrusted_document_with_signals};
use crate::error::{AppError, AppResult};

const MAX_PDF_TEXT_PAGES: u32 = 10;
const MAX_PDF_RENDER_PAGES: u32 = 3;
const MAX_PDF_AUDIT_BYTES: usize = 16 * 1024 * 1024;

pub(super) struct DocInspectOutcome {
    pub metadata: Option<serde_json::Value>,
    pub extracted_text: Option<String>,
    pub security: UntrustedContentReport,
}

pub(super) async fn inspect_pdf(
    store_dir: &Path,
    canon: &Path,
    opts: &MediaInspectOptions,
    extraction_note: &mut Option<String>,
    rendered_assets: &mut Vec<String>,
    inline_visuals: &mut Vec<InlineVisualAsset>,
) -> DocInspectOutcome {
    let max_pages = opts.max_pages.unwrap_or(MAX_PDF_TEXT_PAGES).clamp(1, 25);
    let pdf_audit = match read_bounded_bytes(canon, MAX_PDF_AUDIT_BYTES).await {
        Ok((pdf_bytes, _)) => tokio::task::spawn_blocking(move || audit_pdf_bytes(&pdf_bytes))
            .await
            .unwrap_or_default(),
        Err(_) => Default::default(),
    };

    let (body_text, extract_truncated) = if opts.extract_text {
        resolve_pdf_body(
            canon,
            max_pages,
            &pdf_audit.fallback_stream_text,
            extraction_note,
        )
        .await
    } else {
        (String::new(), false)
    };

    if opts.inline_visuals {
        attach_pdf_page_visuals(
            store_dir,
            canon,
            opts.max_pages.unwrap_or(MAX_PDF_RENDER_PAGES).clamp(1, 5),
            extraction_note,
            rendered_assets,
            inline_visuals,
        )
        .await;
    }

    let (combined, combined_truncated) = combine_pdf_body_and_appendix(
        opts.extract_text,
        &body_text,
        &pdf_audit.audit_appendix,
        extract_truncated,
    );
    let (protected, defanged, body_truncated) = protect_untrusted_document_with_signals(
        "pdf",
        &combined,
        MAX_EXTRACTED_TEXT_BYTES,
        false,
        &pdf_audit.signals,
    );

    let mut pdf_meta = pdf_audit.metadata_json;
    if let Some(obj) = pdf_meta.as_object_mut() {
        obj.insert(
            "output_truncated".to_string(),
            serde_json::json!(body_truncated || combined_truncated),
        );
        obj.insert(
            "remote_images_defanged".to_string(),
            serde_json::json!(defanged.remote_images_defanged),
        );
    }

    let extracted_text = if opts.extract_text && !protected.wrapped_text.is_empty() {
        Some(protected.wrapped_text)
    } else {
        None
    };

    DocInspectOutcome {
        metadata: Some(pdf_meta),
        extracted_text,
        security: protected.report,
    }
}

async fn attach_pdf_page_visuals(
    store_dir: &Path,
    canon: &Path,
    render_pages: u32,
    extraction_note: &mut Option<String>,
    rendered_assets: &mut Vec<String>,
    inline_visuals: &mut Vec<InlineVisualAsset>,
) {
    match render_pdf_pages_png(store_dir, canon, render_pages).await {
        Ok(assets) => {
            for (idx, asset) in assets.into_iter().enumerate() {
                rendered_assets.push(format!("pdf_page_{}", idx + 1));
                inline_visuals.push(asset);
            }
        }
        Err(err) => append_note(
            extraction_note,
            &format!("pdf page render unavailable: {err}"),
        ),
    }
}

async fn resolve_pdf_body(
    canon: &Path,
    max_pages: u32,
    fallback_stream_text: &str,
    extraction_note: &mut Option<String>,
) -> (String, bool) {
    match extract_pdf_text(canon, max_pages).await {
        Ok((txt, truncated)) if !txt.is_empty() => (txt, truncated),
        Ok(_) => (fallback_stream_text.to_string(), false),
        Err(err) => {
            if !fallback_stream_text.is_empty() {
                append_note(
                    extraction_note,
                    "pdftotext unavailable; used pure-Rust PDF stream fallback",
                );
                (fallback_stream_text.to_string(), false)
            } else {
                append_note(
                    extraction_note,
                    &format!("pdf text extraction unavailable: {err}"),
                );
                (String::new(), false)
            }
        }
    }
}

fn combine_pdf_body_and_appendix(
    extract_text: bool,
    body: &str,
    appendix: &str,
    extract_truncated: bool,
) -> (String, bool) {
    let trimmed_app = appendix.trim();
    if !extract_text {
        return (trimmed_app.to_string(), false);
    }
    if trimmed_app.is_empty() {
        let was_cut = extract_truncated || body.len() > MAX_EXTRACTED_TEXT_BYTES;
        let mut out = truncate_utf8_owned(body, MAX_EXTRACTED_TEXT_BYTES);
        if was_cut {
            out.push_str("\n[truncated at 64 KiB]");
        }
        return (out, was_cut);
    }
    let notice = "\n[truncated at 64 KiB]";
    let reserve = trimmed_app.len().saturating_add(notice.len() + 16);
    let body_cap = MAX_EXTRACTED_TEXT_BYTES.saturating_sub(reserve);
    let was_cut = extract_truncated || body.len() > body_cap;
    let mut out = truncate_utf8_owned(body, body_cap);
    if was_cut && out.len() + notice.len() + trimmed_app.len() < MAX_EXTRACTED_TEXT_BYTES {
        out.push_str(notice);
    }
    if !out.is_empty() {
        out.push('\n');
    }
    out.push_str(trimmed_app);
    (out, was_cut)
}

pub(super) async fn inspect_rich_doc(
    canon: &Path,
    mime: &str,
    kind: &str,
    opts: &MediaInspectOptions,
    extraction_note: &mut Option<String>,
) -> AppResult<DocInspectOutcome> {
    let Some(format) = detect_rich_doc_format(mime, canon) else {
        return Ok(DocInspectOutcome {
            metadata: None,
            extracted_text: None,
            security: protect_untrusted_content(kind, "", false).report,
        });
    };
    let should_audit_meta_only = !matches!(format, RichDocumentFormat::Text(_));
    if !opts.extract_text && !should_audit_meta_only {
        return Ok(DocInspectOutcome {
            metadata: None,
            extracted_text: None,
            security: protect_untrusted_content(kind, "", false).report,
        });
    }

    let (raw_bytes, scan_truncated) = match read_bounded_bytes(canon, format.max_read_bytes()).await
    {
        Ok(res) => res,
        Err(err) => {
            append_note(extraction_note, &format!("document read failed: {err}"));
            return Ok(DocInspectOutcome {
                metadata: None,
                extracted_text: None,
                security: protect_untrusted_content(kind, "", false).report,
            });
        }
    };

    let extracted_res = tokio::task::spawn_blocking(move || {
        extract_rich_document(format, &raw_bytes, scan_truncated)
    })
    .await
    .map_err(|e| AppError::Gateway(format!("document extraction worker failed: {e}")))?;

    match extracted_res {
        Ok(res) => Ok(build_rich_doc_outcome(
            res,
            opts.extract_text,
            extraction_note,
        )),
        Err(err) => {
            append_note(
                extraction_note,
                &format!("document extraction rejected: {err}"),
            );
            Ok(DocInspectOutcome {
                metadata: None,
                extracted_text: None,
                security: protect_untrusted_content(kind, "", true).report,
            })
        }
    }
}

fn build_rich_doc_outcome(
    res: crate::domain::doc_extract::RichExtractionResult,
    include_text: bool,
    extraction_note: &mut Option<String>,
) -> DocInspectOutcome {
    if let Some(ref note) = res.doc.note {
        append_note(extraction_note, note);
    }
    let (protected, defanged, body_truncated) = protect_untrusted_document_with_signals(
        res.doc.source_kind,
        &res.doc.raw_text,
        MAX_EXTRACTED_TEXT_BYTES,
        false,
        &res.signals,
    );
    let mut doc_meta = res.doc.metadata;
    if let Some(obj) = doc_meta.as_object_mut() {
        obj.insert(
            "output_truncated".to_string(),
            serde_json::json!(body_truncated),
        );
        obj.insert(
            "hidden_comments_surfaced".to_string(),
            serde_json::json!(defanged.hidden_comments_surfaced),
        );
        obj.insert(
            "remote_images_defanged".to_string(),
            serde_json::json!(defanged.remote_images_defanged),
        );
    }
    let extracted_text = if include_text && !protected.wrapped_text.is_empty() {
        Some(protected.wrapped_text)
    } else {
        None
    };
    DocInspectOutcome {
        metadata: Some(doc_meta),
        extracted_text,
        security: protected.report,
    }
}

async fn read_bounded_bytes(path: &Path, max_bytes: usize) -> AppResult<(Vec<u8>, bool)> {
    let file = tokio::fs::File::open(path).await?;
    let cap = (max_bytes as u64).saturating_add(1);
    let mut reader = file.take(cap);
    let mut buf = Vec::with_capacity(max_bytes.min(64 * 1024));
    reader.read_to_end(&mut buf).await?;
    if buf.len() > max_bytes {
        buf.truncate(max_bytes);
        Ok((buf, true))
    } else {
        Ok((buf, false))
    }
}

fn truncate_utf8_owned(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

async fn extract_pdf_text(pdf_path: &Path, max_pages: u32) -> AppResult<(String, bool)> {
    let last_page = max_pages.to_string();
    let out = timeout(
        SUBPROCESS_TIMEOUT,
        Command::new("pdftotext")
            .args(["-f", "1", "-l", &last_page, "-nopgbrk", "--"])
            .arg(pdf_path)
            .arg("-")
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| AppError::Gateway("pdftotext timed out".to_string()))?
    .map_err(|e| AppError::Gateway(format!("pdftotext failed: {e}")))?;

    if !out.status.success() {
        return Err(AppError::Gateway(format!(
            "pdftotext exited with status {}",
            out.status
        )));
    }
    let raw = String::from_utf8_lossy(&out.stdout);
    let trimmed = raw.trim();
    if trimmed.len() > MAX_EXTRACTED_TEXT_BYTES {
        Ok((truncate_utf8_owned(trimmed, MAX_EXTRACTED_TEXT_BYTES), true))
    } else {
        Ok((trimmed.to_string(), false))
    }
}

async fn render_pdf_pages_png(
    store_dir: &Path,
    pdf_path: &Path,
    max_pages: u32,
) -> AppResult<Vec<InlineVisualAsset>> {
    let mut tmp = TempSubdir::create(store_dir, "pdf").await?;
    let prefix = tmp.dir.join("page");
    let last_page = max_pages.to_string();
    let res = timeout(
        SUBPROCESS_TIMEOUT,
        Command::new("pdftoppm")
            .args(["-png", "-r", "120", "-f", "1", "-l", &last_page, "--"])
            .arg(pdf_path)
            .arg(&prefix)
            .kill_on_drop(true)
            .output(),
    )
    .await;

    let assets = match res {
        Ok(Ok(out)) if out.status.success() => {
            collect_dir_images(&tmp.dir, "image/png", max_pages as usize).await
        }
        Ok(Ok(out)) => Err(AppError::Gateway(format!(
            "pdftoppm exited with status {}",
            out.status
        ))),
        Ok(Err(e)) => Err(AppError::Gateway(format!("pdftoppm failed: {e}"))),
        Err(_) => Err(AppError::Gateway("pdftoppm timed out".to_string())),
    };
    tmp.cleanup().await;
    assets
}

//! Pure-Rust bounded text extractors for downloaded WhatsApp document attachments across
//! Markdown, structured plain text, PDF structural metadata, Word/ODT/RTF/DOC, Excel/ODS/CSV/TSV/XLS,
//! PowerPoint/ODP, EPUB books, and Microsoft Publisher OLE2 files.

pub mod ebook_pub;
pub mod markdown_text;
pub mod ole2;
pub mod pdf_audit;
pub mod presentation;
pub mod spreadsheet;
pub mod word;
pub mod zip_xml;

use std::path::Path;

use ebook_pub::{extract_epub, extract_publisher};
use markdown_text::extract_text_document;
use presentation::{PresentationFormat, extract_presentation};
use spreadsheet::{SpreadsheetFormat, extract_spreadsheet};
use word::{WordDocFormat, extract_word_document};

use crate::error::AppResult;

/// Maximum UTF-8 payload returned inside `extracted_text` before appending a truncation footer.
pub const MAX_EXTRACTED_TEXT_BYTES: usize = 64 * 1024;

/// Maximum raw byte window scanned from plain or Markdown documents to catch trailing injections.
pub const MAX_RAW_TEXT_SCAN_BYTES: usize = 256 * 1024;

/// Plain and structured text formats supported natively without subprocesses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextDocFormat {
    /// Markdown documents (`.md`, `.markdown`, `.mdx`, `.mkd`).
    Markdown,
    /// JSON payloads (`.json`).
    Json,
    /// YAML manifests (`.yaml`, `.yml`).
    Yaml,
    /// TOML configurations (`.toml`).
    Toml,
    /// Plain UTF-8/UTF-16 text and log files (`.txt`, `.log`).
    PlainText,
}

impl TextDocFormat {
    /// Canonical `media_kind` / `source_kind` reported in inspection and nonce envelopes.
    pub fn media_kind(self) -> &'static str {
        match self {
            Self::Markdown => "markdown",
            Self::Json | Self::Yaml | Self::Toml | Self::PlainText => "text",
        }
    }

    /// Detailed format identifier exposed in `MediaInspectionSummary.metadata`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Markdown => "markdown",
            Self::Json => "json",
            Self::Yaml => "yaml",
            Self::Toml => "toml",
            Self::PlainText => "plain_text",
        }
    }
}

/// Unified classification of all pure-Rust extractable non-PDF document formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RichDocumentFormat {
    /// Markdown or structured plain text (`.md`, `.txt`, `.log`, `.json`, `.yaml`, `.toml`).
    Text(TextDocFormat),
    /// Word processing and rich text (`.docx`, `.odt`, `.rtf`, `.doc`).
    Word(WordDocFormat),
    /// Spreadsheets and tabular files (`.xlsx`, `.ods`, `.csv`, `.tsv`, `.xls`).
    Spreadsheet(SpreadsheetFormat),
    /// Slide decks (`.pptx`, `.odp`).
    Presentation(PresentationFormat),
    /// EPUB digital book (`.epub`).
    Epub,
    /// Microsoft Publisher OLE2 publication (`.pub`).
    Publisher,
}

impl RichDocumentFormat {
    /// Canonical `media_kind` / `source_kind` reported in inspection and nonce envelopes.
    pub fn media_kind(self) -> &'static str {
        match self {
            Self::Text(t) => t.media_kind(),
            Self::Word(_) => "word",
            Self::Spreadsheet(_) => "spreadsheet",
            Self::Presentation(_) => "presentation",
            Self::Epub => "ebook",
            Self::Publisher => "publisher",
        }
    }

    /// Maximum raw bytes to read from disk for this document family.
    pub fn max_read_bytes(self) -> usize {
        match self {
            Self::Text(_) | Self::Spreadsheet(SpreadsheetFormat::Csv | SpreadsheetFormat::Tsv) => {
                MAX_RAW_TEXT_SCAN_BYTES
            }
            Self::Word(_)
            | Self::Spreadsheet(_)
            | Self::Presentation(_)
            | Self::Epub
            | Self::Publisher => zip_xml::MAX_ZIP_ARCHIVE_BYTES,
        }
    }
}

/// Extracted raw document content and structured telemetry prior to prompt-injection fencing.
#[derive(Debug, Clone)]
pub struct ExtractedDocument {
    /// Source classification passed to `protect_untrusted_document_with_signals`.
    pub source_kind: &'static str,
    /// Decoded raw document body across the bounded scan window.
    pub raw_text: String,
    /// Format-specific metadata (encoding, counts, structural flags).
    pub metadata: serde_json::Value,
    /// Optional extraction note surfaced in `MediaInspectionSummary.extraction_note`.
    pub note: Option<String>,
}

/// Complete output from `extract_rich_document` including structural security signals.
pub struct RichExtractionResult {
    /// Extracted raw text and metadata.
    pub doc: ExtractedDocument,
    /// Format-specific prompt-injection or active-content signals.
    pub signals: Vec<String>,
}

/// Resolves whether `(mime, path)` corresponds to a plain/Markdown text format.
pub fn detect_text_doc_format(mime: &str, path: &Path) -> Option<TextDocFormat> {
    match detect_rich_doc_format(mime, path) {
        Some(RichDocumentFormat::Text(t)) => Some(t),
        _ => None,
    }
}

/// Resolves `(mime, path)` across all supported non-PDF document formats.
pub fn detect_rich_doc_format(mime: &str, path: &Path) -> Option<RichDocumentFormat> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());

    match ext.as_deref() {
        Some("md" | "markdown" | "mdx" | "mkd") => {
            return Some(RichDocumentFormat::Text(TextDocFormat::Markdown));
        }
        Some("json") => return Some(RichDocumentFormat::Text(TextDocFormat::Json)),
        Some("yaml" | "yml") => return Some(RichDocumentFormat::Text(TextDocFormat::Yaml)),
        Some("toml") => return Some(RichDocumentFormat::Text(TextDocFormat::Toml)),
        Some("txt" | "log") => return Some(RichDocumentFormat::Text(TextDocFormat::PlainText)),
        Some("docx") => return Some(RichDocumentFormat::Word(WordDocFormat::Docx)),
        Some("odt") => return Some(RichDocumentFormat::Word(WordDocFormat::Odt)),
        Some("rtf") => return Some(RichDocumentFormat::Word(WordDocFormat::Rtf)),
        Some("doc") => return Some(RichDocumentFormat::Word(WordDocFormat::Doc)),
        Some("xlsx") => return Some(RichDocumentFormat::Spreadsheet(SpreadsheetFormat::Xlsx)),
        Some("ods") => return Some(RichDocumentFormat::Spreadsheet(SpreadsheetFormat::Ods)),
        Some("csv") => return Some(RichDocumentFormat::Spreadsheet(SpreadsheetFormat::Csv)),
        Some("tsv") => return Some(RichDocumentFormat::Spreadsheet(SpreadsheetFormat::Tsv)),
        Some("xls") => return Some(RichDocumentFormat::Spreadsheet(SpreadsheetFormat::Xls)),
        Some("pptx") => return Some(RichDocumentFormat::Presentation(PresentationFormat::Pptx)),
        Some("odp") => return Some(RichDocumentFormat::Presentation(PresentationFormat::Odp)),
        Some("epub") => return Some(RichDocumentFormat::Epub),
        Some("pub") => return Some(RichDocumentFormat::Publisher),
        Some(_) => {}
        None => {}
    }

    let base_mime = mime.split(';').next().unwrap_or(mime).trim();
    match base_mime {
        "text/markdown" | "text/x-markdown" => {
            Some(RichDocumentFormat::Text(TextDocFormat::Markdown))
        }
        "application/json" => Some(RichDocumentFormat::Text(TextDocFormat::Json)),
        "application/yaml" | "application/x-yaml" | "text/yaml" | "text/x-yaml" => {
            Some(RichDocumentFormat::Text(TextDocFormat::Yaml))
        }
        "application/toml" | "text/toml" => Some(RichDocumentFormat::Text(TextDocFormat::Toml)),
        "text/plain" if ext.is_none() => Some(RichDocumentFormat::Text(TextDocFormat::PlainText)),
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => {
            Some(RichDocumentFormat::Word(WordDocFormat::Docx))
        }
        "application/vnd.oasis.opendocument.text" => {
            Some(RichDocumentFormat::Word(WordDocFormat::Odt))
        }
        "application/rtf" | "text/rtf" => Some(RichDocumentFormat::Word(WordDocFormat::Rtf)),
        "application/msword" => Some(RichDocumentFormat::Word(WordDocFormat::Doc)),
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => {
            Some(RichDocumentFormat::Spreadsheet(SpreadsheetFormat::Xlsx))
        }
        "application/vnd.oasis.opendocument.spreadsheet" => {
            Some(RichDocumentFormat::Spreadsheet(SpreadsheetFormat::Ods))
        }
        "text/csv" => Some(RichDocumentFormat::Spreadsheet(SpreadsheetFormat::Csv)),
        "text/tab-separated-values" => {
            Some(RichDocumentFormat::Spreadsheet(SpreadsheetFormat::Tsv))
        }
        "application/vnd.ms-excel" => Some(RichDocumentFormat::Spreadsheet(SpreadsheetFormat::Xls)),
        "application/vnd.openxmlformats-officedocument.presentationml.presentation" => {
            Some(RichDocumentFormat::Presentation(PresentationFormat::Pptx))
        }
        "application/vnd.oasis.opendocument.presentation" => {
            Some(RichDocumentFormat::Presentation(PresentationFormat::Odp))
        }
        "application/epub+zip" => Some(RichDocumentFormat::Epub),
        "application/x-mspublisher" | "application/vnd.ms-publisher" => {
            Some(RichDocumentFormat::Publisher)
        }
        _ => None,
    }
}

/// Extracts raw text, structured metadata, and format-specific security signals in pure Rust.
pub fn extract_rich_document(
    format: RichDocumentFormat,
    bytes: &[u8],
    scan_truncated: bool,
) -> AppResult<RichExtractionResult> {
    match format {
        RichDocumentFormat::Text(t) => {
            let doc = extract_text_document(t, bytes, scan_truncated)?;
            Ok(RichExtractionResult {
                doc,
                signals: Vec::new(),
            })
        }
        RichDocumentFormat::Word(w) => {
            let res = extract_word_document(w, bytes)?;
            Ok(RichExtractionResult {
                doc: res.doc,
                signals: res.signals,
            })
        }
        RichDocumentFormat::Spreadsheet(s) => {
            let res = extract_spreadsheet(s, bytes, scan_truncated)?;
            Ok(RichExtractionResult {
                doc: res.doc,
                signals: res.signals,
            })
        }
        RichDocumentFormat::Presentation(p) => {
            let res = extract_presentation(p, bytes)?;
            Ok(RichExtractionResult {
                doc: res.doc,
                signals: res.signals,
            })
        }
        RichDocumentFormat::Epub => {
            let res = extract_epub(bytes)?;
            Ok(RichExtractionResult {
                doc: res.doc,
                signals: res.signals,
            })
        }
        RichDocumentFormat::Publisher => {
            let res = extract_publisher(bytes)?;
            Ok(RichExtractionResult {
                doc: res.doc,
                signals: res.signals,
            })
        }
    }
}

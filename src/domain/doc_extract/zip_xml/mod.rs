//! Bounded pure-Rust PKZIP reader with anti-zip-bomb defenses, quote-aware linear-time XML
//! scanning helpers, and archive builders used by integration and stress tests.

pub mod archive;
pub mod fixtures;
pub mod xml_scan;

pub use archive::{
    BoundedZipArchive, MAX_COMPRESSION_RATIO, MAX_SINGLE_ENTRY_UNCOMPRESSED,
    MAX_TOTAL_UNCOMPRESSED, MAX_ZIP_ARCHIVE_BYTES, MAX_ZIP_ENTRIES, resolve_zip_relative_path,
};
pub use fixtures::build_zip_bytes;
pub use xml_scan::{
    decode_xml_entities, extract_xml_attr, extract_xml_tag_texts, find_xml_tag_end,
    strip_inner_xml_tags,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_deflate_entries_and_blocks_zip_bombs_and_traversal() {
        let zip = build_zip_bytes(&[("doc/hello.xml", b"<p>Hola &amp; mundo</p>", true)]).unwrap();
        let mut reader = BoundedZipArchive::parse(&zip).unwrap();
        let xml = reader.read_entry_string("doc/hello.xml", 1024).unwrap();
        assert_eq!(extract_xml_tag_texts(&xml, "p"), vec!["Hola & mundo"]);

        let zeros = vec![b'A'; 600 * 1024];
        let bomb = build_zip_bytes(&[("bomb.xml", &zeros, true)]).unwrap();
        let mut bomb_reader = BoundedZipArchive::parse(&bomb).unwrap();
        let err = bomb_reader
            .read_entry_bytes("bomb.xml", MAX_SINGLE_ENTRY_UNCOMPRESSED)
            .unwrap_err();
        assert!(err.to_string().contains("zip bomb"));

        let trav = build_zip_bytes(&[("../evil.xml", b"x", false)]).unwrap();
        assert!(BoundedZipArchive::parse(&trav).is_err());

        assert_eq!(
            resolve_zip_relative_path("xl", "../xl/worksheets/sheet2.xml"),
            "xl/worksheets/sheet2.xml"
        );
        assert_eq!(
            resolve_zip_relative_path("xl", "/xl/worksheets/sheet1.xml"),
            "xl/worksheets/sheet1.xml"
        );
        assert_eq!(
            resolve_zip_relative_path("OEBPS/opf", "../Text/Cap%C3%ADtulo%201.xhtml#sec1"),
            "OEBPS/Text/Capítulo 1.xhtml"
        );
    }

    #[test]
    fn xml_tag_end_and_tag_text_extraction_handle_quotes_and_closing_whitespace() {
        let tag = r#"<sheet a=">" state="veryHidden" name="Hidden"/>"#;
        let end = find_xml_tag_end(tag).unwrap();
        assert_eq!(end, tag.len() - 1);

        let xml = r#"<meta><dc:title attr=">">Titulo</dc:title ><dc:title>Otro</dc:title></meta>"#;
        assert_eq!(extract_xml_tag_texts(xml, "title"), vec!["Titulo", "Otro"]);

        let amps = "&".repeat(60_000);
        let decoded = decode_xml_entities(&amps);
        assert_eq!(decoded.len(), 60_000);
    }
}

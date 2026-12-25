//! Multi-harness SQLite FTS5 query compiler, accent-insensitive chat/sender name resolvers,
//! attachment media-type SQL predicates, and match-centered token-saving snippet extraction.

mod filters;
mod fts;

pub use crate::domain::text::{normalize_for_search, truncate_content_around_query};
pub use filters::looks_like_jid_or_phone;
pub use fts::build_fts_query;

pub(super) use filters::{
    ResolvedSenderFilter, append_media_type_filter, resolve_chat_filter_jids, resolve_sender_filter,
};
pub(super) use fts::append_like_fallback_filter;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fts_compiler_handles_prefixes_phrases_booleans_punctuation_and_unclosed_quotes() {
        assert_eq!(
            build_fts_query("recet medica").as_deref(),
            Some("\"recet\"* AND \"medica\"*")
        );
        assert_eq!(
            build_fts_query("factura OR boleta").as_deref(),
            Some("\"factura\"* OR \"boleta\"*")
        );
        assert_eq!(
            build_fts_query("\"informe final\" 2026 -borrador").as_deref(),
            Some("\"informe final\" AND \"2026\"* NOT \"borrador\"*")
        );
        assert_eq!(
            build_fts_query("si ia*").as_deref(),
            Some("\"si\" AND \"ia\"*")
        );
        assert_eq!(
            build_fts_query("Contrato_Arriendo-2026.pdf").as_deref(),
            Some("\"Contrato\"* AND \"Arriendo\"* AND \"2026\"* AND \"pdf\"*")
        );
        assert_eq!(
            build_fts_query("OR AND NOT \"frase sin cerrar C++").as_deref(),
            Some("\"frase\"* AND \"sin\"* AND \"cerrar\"* AND \"C\"")
        );
        assert_eq!(build_fts_query("👍 🔒 ..."), None);
    }

    #[test]
    fn snippet_truncation_centers_around_matched_accented_term() {
        let long = format!(
            "{}La facturación electrónica quedó aprobada ayer.{}",
            "x".repeat(300),
            "y".repeat(300)
        );
        let snip = truncate_content_around_query(&long, Some("facturacion"), 80);
        assert!(snip.contains("facturación electrónica"));
        assert!(snip.starts_with('…'));
        assert!(snip.contains("[+"));
    }
}

//! Pure text normalization and match-centered snippet truncation helpers shared across
//! prompt-injection guards, SQLite search, and MCP tool discovery.

const MIN_SNIPPET_CHARS: usize = 40;

/// Normalizes a string to lowercase ASCII tokens, folding common Spanish/Latin diacritics.
pub fn normalize_for_search(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        let folded = match ch {
            'á' | 'à' | 'ä' | 'â' | 'Á' | 'À' | 'Ä' | 'Â' => 'a',
            'é' | 'è' | 'ë' | 'ê' | 'É' | 'È' | 'Ë' | 'Ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' | 'Í' | 'Ì' | 'Ï' | 'Î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' | 'Ó' | 'Ò' | 'Ö' | 'Ô' => 'o',
            'ú' | 'ù' | 'ü' | 'û' | 'Ú' | 'Ù' | 'Ü' | 'Û' => 'u',
            'ñ' | 'Ñ' => 'n',
            c if c.is_ascii_alphanumeric() => c.to_ascii_lowercase(),
            '_' | '-' => ' ',
            _ => ' ',
        };
        out.push(folded);
    }
    out
}

/// Extracts a match-centered character snippet of at most `max_chars` (floored at 40 chars)
/// from `content`, preserving surrounding context around the first matched query term.
pub fn truncate_content_around_query(
    content: &str,
    raw_query: Option<&str>,
    max_chars: usize,
) -> String {
    let cap = max_chars.max(MIN_SNIPPET_CHARS);
    let chars: Vec<char> = content.chars().collect();
    if chars.len() <= cap {
        return content.to_string();
    }

    let match_char_idx = raw_query
        .and_then(|q| find_first_query_term_char_offset(&chars, q))
        .unwrap_or(0);

    let half = cap / 2;
    let mut start = match_char_idx.saturating_sub(half);
    if start + cap > chars.len() {
        start = chars.len() - cap;
    }
    let end = start + cap;
    let omitted = chars.len() - cap;

    let window: String = chars[start..end].iter().collect();
    match (start > 0, end < chars.len()) {
        (true, true) => format!("…{window}… [+{omitted} chars]"),
        (true, false) => format!("…{window} [+{omitted} chars]"),
        (false, true) => format!("{window}… [+{omitted} chars]"),
        (false, false) => window,
    }
}

fn find_first_query_term_char_offset(chars: &[char], raw_query: &str) -> Option<usize> {
    let terms: Vec<Vec<char>> = extract_alnum_words(raw_query)
        .into_iter()
        .filter(|w| !matches!(w.as_str(), "OR" | "AND" | "NOT"))
        .map(|w| w.chars().map(fold_single_char).collect::<Vec<char>>())
        .filter(|w| !w.is_empty())
        .collect();
    if terms.is_empty() {
        return None;
    }

    let folded_hay: Vec<char> = chars.iter().copied().map(fold_single_char).collect();
    let mut best: Option<usize> = None;
    for needle in &terms {
        if let Some(pos) = find_subslice_kmp(&folded_hay, needle) {
            best = Some(best.map_or(pos, |b| b.min(pos)));
        }
    }
    best
}

fn find_subslice_kmp(haystack: &[char], needle: &[char]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    let mut lps = vec![0usize; needle.len()];
    let mut len = 0usize;
    for i in 1..needle.len() {
        while len > 0 && needle[i] != needle[len] {
            len = lps[len - 1];
        }
        if needle[i] == needle[len] {
            len += 1;
            lps[i] = len;
        }
    }

    let mut j = 0usize;
    for (i, &ch) in haystack.iter().enumerate() {
        while j > 0 && ch != needle[j] {
            j = lps[j - 1];
        }
        if ch == needle[j] {
            j += 1;
            if j == needle.len() {
                return Some(i + 1 - j);
            }
        }
    }
    None
}

fn extract_alnum_words(input: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    for ch in input.chars() {
        if ch.is_alphanumeric() {
            current.push(ch);
        } else if !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

fn fold_single_char(c: char) -> char {
    let lower = c.to_lowercase().next().unwrap_or(c);
    match lower {
        'á' | 'à' | 'ä' | 'â' | 'ã' | 'å' => 'a',
        'é' | 'è' | 'ë' | 'ê' => 'e',
        'í' | 'ì' | 'ï' | 'î' => 'i',
        'ó' | 'ò' | 'ö' | 'ô' | 'õ' => 'o',
        'ú' | 'ù' | 'ü' | 'û' => 'u',
        'ñ' => 'n',
        'ç' => 'c',
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_diacritics_and_separators() {
        assert_eq!(
            normalize_for_search("Enviar_Audio-Rápido Ñandú!"),
            "enviar audio rapido nandu "
        );
    }

    #[test]
    fn truncates_around_matched_accented_term() {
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

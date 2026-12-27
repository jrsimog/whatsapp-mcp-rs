//! Fault-tolerant SQLite FTS5 query compiler and `LIKE` fallback expression builder.

use rusqlite::types::Value;

const MIN_AUTO_PREFIX_CHARS: usize = 3;
const MAX_FTS_LEXEMES: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
enum FtsLexeme {
    Phrase(String),
    Words {
        words: Vec<String>,
        explicit_star: bool,
    },
    Excluded(String),
    Or,
    Not,
}

/// Compiles arbitrary natural-language or LLM-authored search strings into a fault-tolerant
/// SQLite FTS5 `MATCH` expression supporting automatic prefix matching (`>= 3` chars), quoted
/// exact phrases (`"..."`), boolean `OR` / `|`, leading or inline `-exclude` terms, compound
/// phrase exclusions (`-contrato_viejo` -> `NOT "contrato viejo"`), and parenthesized `OR NOT`
/// precedence (`(a OR b) NOT c`).
///
/// Returns `None` when the input contains no positive alphanumeric search terms (for example,
/// pure emoji queries or purely negative `-spam` queries), signaling the caller to fall back
/// to escaped `LIKE` / `NOT LIKE`.
pub fn build_fts_query(raw: &str) -> Option<String> {
    let lexemes = lex_search_input(raw);
    if lexemes.is_empty() {
        return None;
    }

    let mut positives: Vec<String> = Vec::new();
    let mut negatives: Vec<String> = Vec::new();
    let mut pending_or = false;
    let mut pending_not = false;
    let mut has_or = false;

    for lex in lexemes {
        match lex {
            FtsLexeme::Or => {
                if !positives.is_empty() && !pending_not {
                    pending_or = true;
                }
            }
            FtsLexeme::Not => {
                if !positives.is_empty() {
                    pending_not = true;
                    pending_or = false;
                }
            }
            FtsLexeme::Excluded(expr) => {
                negatives.push(expr);
                pending_not = false;
                pending_or = false;
            }
            FtsLexeme::Phrase(phrase) => {
                if pending_not {
                    negatives.push(phrase);
                    pending_not = false;
                } else {
                    push_positive_term(&mut positives, phrase, &mut pending_or, &mut has_or);
                }
            }
            FtsLexeme::Words {
                words,
                explicit_star,
            } => {
                if pending_not {
                    negatives.push(format_excluded_words(&words, explicit_star));
                    pending_not = false;
                } else {
                    let last_idx = words.len().saturating_sub(1);
                    for (idx, word) in words.into_iter().enumerate() {
                        let expr = format_fts_word(&word, explicit_star && idx == last_idx);
                        push_positive_term(&mut positives, expr, &mut pending_or, &mut has_or);
                    }
                }
            }
        }
    }

    if positives.is_empty() {
        return None;
    }

    let mut out = if has_or && !negatives.is_empty() {
        format!("({})", positives.join(" "))
    } else {
        positives.join(" ")
    };
    for neg in negatives {
        out.push_str(" NOT ");
        out.push_str(&neg);
    }
    Some(out)
}

/// Escapes SQLite `LIKE` wildcards (`%`, `_`, and `\`) using `\` as the escape character.
pub(super) fn escape_like_pattern(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Appends escaped `LIKE` / `NOT LIKE` predicates when [`build_fts_query`] returns `None`.
pub(in crate::storage::sqlite) fn append_like_fallback_filter(
    raw: &str,
    wheres: &mut Vec<String>,
    params_vec: &mut Vec<Value>,
) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }

    let (positives, negatives) = parse_fallback_terms(trimmed);

    if negatives.is_empty() {
        push_positive_like(trimmed, wheres, params_vec);
        return;
    }

    for pos in positives {
        push_positive_like(&pos, wheres, params_vec);
    }
    for neg in negatives {
        let raw_clean = neg.trim_end_matches('*');
        if raw_clean.is_empty() {
            continue;
        }
        push_negative_like(raw_clean, wheres, params_vec);
        let words = extract_alnum_words(raw_clean);
        if words.len() > 1 {
            let joined = words.join(" ");
            push_negative_like(&joined, wheres, params_vec);
        }
    }
}

fn parse_fallback_terms(trimmed: &str) -> (Vec<String>, Vec<String>) {
    let mut positives = Vec::new();
    let mut negatives = Vec::new();
    let mut chars = trimmed.chars().peekable();
    let mut seen = 0usize;

    while seen < MAX_FTS_LEXEMES {
        let Some(&ch) = chars.peek() else {
            break;
        };
        if ch.is_whitespace() {
            let _ = chars.next();
            continue;
        }
        if ch == '-' {
            let _ = chars.next();
            if chars.peek() == Some(&'"') {
                let _ = chars.next();
                let (inner, _closed) = read_until_quote(&mut chars);
                let phrase = inner.trim();
                if !phrase.is_empty() {
                    negatives.push(phrase.to_string());
                    seen += 1;
                }
                continue;
            }
            let rest = read_unquoted_token(&mut chars);
            if rest.chars().next().is_some_and(char::is_alphabetic) {
                negatives.push(rest);
            } else {
                positives.push(format!("-{rest}"));
            }
            seen += 1;
            continue;
        }
        if ch == '"' {
            let _ = chars.next();
            let (inner, _closed) = read_until_quote(&mut chars);
            let phrase = inner.trim();
            if !phrase.is_empty() {
                positives.push(phrase.to_string());
                seen += 1;
            }
            continue;
        }
        let token = read_unquoted_token(&mut chars);
        if !matches!(token.as_str(), "OR" | "|" | "AND" | "&" | "NOT") && !token.is_empty() {
            positives.push(token);
            seen += 1;
        }
    }
    (positives, negatives)
}

fn read_until_quote(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> (String, bool) {
    let mut buf = String::new();
    for next_ch in chars.by_ref() {
        if next_ch == '"' {
            return (buf, true);
        }
        buf.push(next_ch);
    }
    (buf, false)
}

fn read_unquoted_token(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    let mut token = String::new();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() || c == '"' {
            break;
        }
        token.push(c);
        let _ = chars.next();
    }
    token
}

fn push_positive_term(
    positives: &mut Vec<String>,
    expr: String,
    pending_or: &mut bool,
    has_or: &mut bool,
) {
    if !positives.is_empty() {
        if *pending_or {
            positives.push("OR".to_string());
            *has_or = true;
            *pending_or = false;
        } else {
            positives.push("AND".to_string());
        }
    } else {
        *pending_or = false;
    }
    positives.push(expr);
}

fn push_positive_like(needle: &str, wheres: &mut Vec<String>, params_vec: &mut Vec<Value>) {
    wheres.push(
        "(LOWER(m.content) LIKE LOWER(?) ESCAPE '\\' OR LOWER(COALESCE(m.filename, '')) LIKE LOWER(?) ESCAPE '\\')"
            .to_string(),
    );
    let pat = format!("%{}%", escape_like_pattern(needle));
    params_vec.push(Value::Text(pat.clone()));
    params_vec.push(Value::Text(pat));
}

fn push_negative_like(needle: &str, wheres: &mut Vec<String>, params_vec: &mut Vec<Value>) {
    wheres.push(
        "(LOWER(m.content) NOT LIKE LOWER(?) ESCAPE '\\' AND LOWER(COALESCE(m.filename, '')) NOT LIKE LOWER(?) ESCAPE '\\')"
            .to_string(),
    );
    let pat = format!("%{}%", escape_like_pattern(needle));
    params_vec.push(Value::Text(pat.clone()));
    params_vec.push(Value::Text(pat));
}

fn lex_search_input(raw: &str) -> Vec<FtsLexeme> {
    let mut lexemes = Vec::new();
    let mut chars = raw.chars().peekable();

    while lexemes.len() < MAX_FTS_LEXEMES {
        let Some(&ch) = chars.peek() else {
            break;
        };
        if ch.is_whitespace() {
            let _ = chars.next();
            continue;
        }
        if ch == '"' {
            let _ = chars.next();
            lex_quoted_segment(&mut chars, &mut lexemes, false);
            continue;
        }
        if ch == '-' {
            let _ = chars.next();
            if chars.peek() == Some(&'"') {
                let _ = chars.next();
                lex_quoted_segment(&mut chars, &mut lexemes, true);
                continue;
            }
            let mut token = String::from('-');
            token.push_str(&read_unquoted_token(&mut chars));
            append_unquoted_segment(&token, &mut lexemes);
            continue;
        }

        let token = read_unquoted_token(&mut chars);
        append_unquoted_segment(&token, &mut lexemes);
    }

    lexemes.truncate(MAX_FTS_LEXEMES);
    lexemes
}

fn lex_quoted_segment(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    out: &mut Vec<FtsLexeme>,
    negated: bool,
) {
    let (phrase_buf, closed) = read_until_quote(chars);
    if closed {
        let words = extract_alnum_words(&phrase_buf);
        if !words.is_empty() {
            let expr = format!("\"{}\"", words.join(" "));
            if negated {
                out.push(FtsLexeme::Excluded(expr));
            } else {
                out.push(FtsLexeme::Phrase(expr));
            }
        }
    } else if negated {
        append_unquoted_segment(&format!("-{phrase_buf}"), out);
    } else {
        append_unquoted_segment(&phrase_buf, out);
    }
}

fn append_unquoted_segment(token: &str, lexemes: &mut Vec<FtsLexeme>) {
    let trimmed = token.trim();
    if trimmed.is_empty() || lexemes.len() >= MAX_FTS_LEXEMES {
        return;
    }
    if matches!(trimmed, "OR" | "|") {
        lexemes.push(FtsLexeme::Or);
        return;
    }
    if matches!(trimmed, "AND" | "&") {
        return;
    }
    if trimmed == "NOT" {
        lexemes.push(FtsLexeme::Not);
        return;
    }

    if let Some(excluded) = trimmed.strip_prefix('-')
        && excluded.chars().next().is_some_and(char::is_alphabetic)
    {
        let explicit_star = excluded.ends_with('*');
        let words = extract_alnum_words(excluded);
        if !words.is_empty() {
            lexemes.push(FtsLexeme::Excluded(format_excluded_words(
                &words,
                explicit_star,
            )));
            return;
        }
    }

    let remaining = MAX_FTS_LEXEMES.saturating_sub(lexemes.len());
    let explicit_star = trimmed.ends_with('*');
    let mut words = extract_alnum_words(trimmed);
    if !words.is_empty() {
        words.truncate(remaining);
        lexemes.push(FtsLexeme::Words {
            words,
            explicit_star,
        });
    }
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

fn format_excluded_words(words: &[String], explicit_star: bool) -> String {
    if words.len() == 1 {
        format_fts_word(&words[0], explicit_star)
    } else {
        format!("\"{}\"", words.join(" "))
    }
}

fn format_fts_word(word: &str, explicit_star: bool) -> String {
    if explicit_star || word.chars().count() >= MIN_AUTO_PREFIX_CHARS {
        format!("\"{word}\"*")
    } else {
        format!("\"{word}\"")
    }
}

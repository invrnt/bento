//! Port of `bento/domain/search_terms.py`.
//!
//! Lexical matching rules of search: which query words count, and how a word matches a name or a text.
//!
//! Pure: no IO. Used by FTS, file-name, metadata, folder, album and OCR matching (`product/search.md` §Lexical
//! matching). This module also holds the Python `str` compatibility helpers (`casefold`, `isspace`, `isalpha`,
//! `isdigit`, `strip`, `split`, `splitlines`) the other domain modules need to match the Python reference exactly.

use std::collections::{BTreeSet, HashSet};

use once_cell::sync::Lazy;
use regex::Regex;
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::canonical_combining_class;

/// A query word matches the start of a longer word only from this length on («fact» → «factura», not «car» →
/// «carbonara»).
pub const MIN_PREFIX_CHARS: usize = 4;
/// A prefix match counts half a word: «bill» → «billete» is weaker evidence than «bill» → «bill».
pub const PREFIX_CREDIT: f64 = 0.5;

/// Spanish and English function words. They are dropped from scoring, except inside a quoted phrase or when the
/// whole query is made of them.
pub const STOP_WORDS_LIST: &[&str] = &[
    // es
    "a", "al", "algo", "como", "con", "contra", "cual", "cuando", "de", "del", "desde", "donde", "durante", "e", "el",
    "ella", "en", "entre", "era", "es", "esa", "ese", "eso", "esta", "este", "esto", "fue", "ha", "hay", "la", "las",
    "le", "les", "lo", "los", "mas", "me", "mi", "mis", "muy", "no", "nos", "o", "os", "para", "pero", "por", "que",
    "se", "sin", "sobre", "su", "sus", "te", "tu", "tus", "u", "un", "una", "unas", "uno", "unos", "y", "ya", "yo",
    // en
    "an", "and", "are", "as", "at", "be", "by", "for", "from", "in", "into", "is", "it", "its", "my", "of", "on", "or",
    "our", "the", "their", "this", "that", "to", "was", "were", "with", "your",
];

pub static STOP_WORDS: Lazy<HashSet<&'static str>> = Lazy::new(|| STOP_WORDS_LIST.iter().copied().collect());

/// Character class of Python's `\w` for `str` patterns (`str.isalnum()` plus `_`).
pub const PY_WORD_CLASS: &str = r"\p{L}\p{N}_";

static PHRASE_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r#""([^"]+)""#).expect("valid phrase regex"));
static QUERY_WORD_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(&format!(r"[{PY_WORD_CLASS}@.\-]+")).expect("valid query word regex"));
static WORD_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"[\p{L}\p{N}]+").expect("valid word regex"));
const SEPARATORS: &[char] = &['.', '_', '-', '@'];

// --------------------------------------------------------------------------------------
// Python `str` compatibility helpers

static ALPHA_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\A\p{L}\z").expect("valid alpha regex"));
static DECIMAL_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\A\p{Nd}\z").expect("valid decimal regex"));
static SYMBOL_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\A[\p{So}\p{Sk}\p{Co}]\z").expect("valid symbol regex"));

fn char_matches(re: &Regex, c: char) -> bool {
    let mut buf = [0u8; 4];
    re.is_match(c.encode_utf8(&mut buf))
}

/// Python `str.isspace()` for one character (and what Python's `\s` matches).
pub fn is_py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Python `str.isalpha()` for one character (general category `L*`).
pub fn py_isalpha(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_alphabetic();
    }
    char_matches(&ALPHA_RE, c)
}

/// Python `str.isdigit()` for one character: decimal digits plus the `Numeric_Type=Digit` characters
/// (superscripts, subscripts, circled digits).
pub fn py_isdigit(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_digit();
    }
    if char_matches(&DECIMAL_RE, c) {
        return true;
    }
    matches!(
        c as u32,
        0x00B2..=0x00B3
            | 0x00B9
            | 0x1369..=0x1371
            | 0x19DA
            | 0x2070
            | 0x2074..=0x2079
            | 0x2080..=0x2089
            | 0x2460..=0x2468
            | 0x2474..=0x247C
            | 0x2488..=0x2490
            | 0x24EA
            | 0x24F5..=0x24FD
            | 0x24FF
            | 0x2776..=0x277E
            | 0x2780..=0x2788
            | 0x278A..=0x2792
            | 0x10A40..=0x10A43
            | 0x1F100..=0x1F10A
    )
}

/// General category `So`, `Sk` or `Co` (Python `unicodedata.category(c) in {"So", "Sk", "Cs", "Co"}`; surrogates
/// cannot occur in a Rust `char`).
pub fn is_symbol_category(c: char) -> bool {
    char_matches(&SYMBOL_RE, c)
}

/// Python `str.strip()` with no arguments.
pub fn py_strip(text: &str) -> &str {
    text.trim_matches(is_py_space)
}

/// Python `str.rstrip()` with no arguments.
pub fn py_rstrip(text: &str) -> &str {
    text.trim_end_matches(is_py_space)
}

/// Python `str.split()` with no arguments.
pub fn py_split_whitespace(text: &str) -> Vec<&str> {
    text.split(is_py_space).filter(|part| !part.is_empty()).collect()
}

/// Python `str.splitlines()` (line boundaries `\n`, `\r`, `\r\n`, `\v`, `\f`, `\x1c`-`\x1e`, `\x85`, U+2028, U+2029).
pub fn py_splitlines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut iter = text.char_indices().peekable();
    while let Some((index, c)) = iter.next() {
        let boundary = matches!(
            c,
            '\n' | '\r' | '\u{0b}' | '\u{0c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}'
        );
        if !boundary {
            continue;
        }
        lines.push(&text[start..index]);
        let mut next = index + c.len_utf8();
        if c == '\r'
            && let Some(&(_, '\n')) = iter.peek()
        {
            iter.next();
            next += 1;
        }
        start = next;
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

/// Full case foldings (Unicode `CaseFolding.txt` status F) that differ from the lowercase mapping.
fn full_casefold(c: char) -> Option<&'static str> {
    Some(match c {
        '\u{00DF}' | '\u{1E9E}' => "ss",
        '\u{0149}' => "\u{02BC}n",
        '\u{01F0}' => "j\u{030C}",
        '\u{0390}' => "\u{03B9}\u{0308}\u{0301}",
        '\u{03B0}' => "\u{03C5}\u{0308}\u{0301}",
        '\u{0587}' => "\u{0565}\u{0582}",
        '\u{1E96}' => "h\u{0331}",
        '\u{1E97}' => "t\u{0308}",
        '\u{1E98}' => "w\u{030A}",
        '\u{1E99}' => "y\u{030A}",
        '\u{1E9A}' => "a\u{02BE}",
        '\u{1F50}' => "\u{03C5}\u{0313}",
        '\u{1F52}' => "\u{03C5}\u{0313}\u{0300}",
        '\u{1F54}' => "\u{03C5}\u{0313}\u{0301}",
        '\u{1F56}' => "\u{03C5}\u{0313}\u{0342}",
        '\u{1FB6}' => "\u{03B1}\u{0342}",
        '\u{1FC6}' => "\u{03B7}\u{0342}",
        '\u{1FD2}' => "\u{03B9}\u{0308}\u{0300}",
        '\u{1FD3}' => "\u{03B9}\u{0308}\u{0301}",
        '\u{1FD6}' => "\u{03B9}\u{0342}",
        '\u{1FD7}' => "\u{03B9}\u{0308}\u{0342}",
        '\u{1FE2}' => "\u{03C5}\u{0308}\u{0300}",
        '\u{1FE3}' => "\u{03C5}\u{0308}\u{0301}",
        '\u{1FE4}' => "\u{03C1}\u{0313}",
        '\u{1FE6}' => "\u{03C5}\u{0342}",
        '\u{1FE7}' => "\u{03C5}\u{0308}\u{0342}",
        '\u{1FF6}' => "\u{03C9}\u{0342}",
        '\u{FB00}' => "ff",
        '\u{FB01}' => "fi",
        '\u{FB02}' => "fl",
        '\u{FB03}' => "ffi",
        '\u{FB04}' => "ffl",
        '\u{FB05}' | '\u{FB06}' => "st",
        '\u{FB13}' => "\u{0574}\u{0576}",
        '\u{FB14}' => "\u{0574}\u{0565}",
        '\u{FB15}' => "\u{0574}\u{056B}",
        '\u{FB16}' => "\u{057E}\u{0576}",
        '\u{FB17}' => "\u{0574}\u{056D}",
        _ => return None,
    })
}

/// Simple case foldings that differ from the lowercase mapping.
fn simple_casefold(c: char) -> Option<char> {
    let code = c as u32;
    // Cherokee folds to the uppercase letters.
    if (0x13A0..=0x13F5).contains(&code) {
        return Some(c);
    }
    if (0x13F8..=0x13FD).contains(&code) {
        return char::from_u32(code - 8);
    }
    if (0xAB70..=0xABBF).contains(&code) {
        return char::from_u32(code - 0xAB70 + 0x13A0);
    }
    Some(match c {
        '\u{00B5}' => '\u{03BC}',
        '\u{017F}' => 's',
        '\u{0345}' | '\u{1FBE}' => '\u{03B9}',
        '\u{03C2}' => '\u{03C3}',
        '\u{03D0}' => '\u{03B2}',
        '\u{03D1}' => '\u{03B8}',
        '\u{03D5}' => '\u{03C6}',
        '\u{03D6}' => '\u{03C0}',
        '\u{03F0}' => '\u{03BA}',
        '\u{03F1}' => '\u{03C1}',
        '\u{03F5}' => '\u{03B5}',
        '\u{1E9B}' => '\u{1E61}',
        '\u{1C80}' => '\u{0432}',
        '\u{1C81}' => '\u{0434}',
        '\u{1C82}' => '\u{043E}',
        '\u{1C83}' => '\u{0441}',
        '\u{1C84}' | '\u{1C85}' => '\u{0442}',
        '\u{1C86}' => '\u{044A}',
        '\u{1C87}' => '\u{0463}',
        '\u{1C88}' => '\u{A64B}',
        _ => return None,
    })
}

/// Python `str.casefold()`. Covers the full foldings of Latin, Greek (without iota subscripts), Armenian and the
/// ligatures, plus every simple folding that differs from `char::to_lowercase`.
pub fn casefold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if let Some(full) = full_casefold(c) {
            out.push_str(full);
            continue;
        }
        if let Some(simple) = simple_casefold(c) {
            out.push(simple);
            continue;
        }
        for lower in c.to_lowercase() {
            out.push(if lower == '\u{03C2}' { '\u{03C3}' } else { lower });
        }
    }
    out
}

/// Order-preserving de-duplication (Python `dict.fromkeys`).
pub fn dedupe<T: Clone + Eq + std::hash::Hash>(items: impl IntoIterator<Item = T>) -> Vec<T> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        if seen.insert(item.clone()) {
            out.push(item);
        }
    }
    out
}

// --------------------------------------------------------------------------------------
// Lexical matching

/// Case- and accent-insensitive form («Reunión» → «reunion»), like FTS5's `unicode61` tokenizer.
pub fn fold(text: &str) -> String {
    casefold(text)
        .nfkd()
        .filter(|c| canonical_combining_class(*c) == 0)
        .collect()
}

/// The folded words of a name or a text: letters and digits, split on everything else (`-`, `_`, `.`).
pub fn words(text: &str) -> Vec<String> {
    let folded = fold(text);
    WORD_RE.find_iter(&folded).map(|m| m.as_str().to_string()).collect()
}

/// What a query asks of names and texts.
///
/// `terms` are single folded words; `fragments` are typed name pieces with separators («recibo-abril», «IMG_2210»,
/// «notas.txt»), matched as substrings of the folded name; `phrases` are the quoted parts, matched word for word in
/// order, stop words included. `needles` are the lowercased, unfolded forms, for SQL prefilters and highlighting.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LexicalQuery {
    pub terms: Vec<String>,
    pub fragments: Vec<String>,
    pub phrases: Vec<Vec<String>>,
    pub needles: Vec<String>,
}

impl LexicalQuery {
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty() && self.fragments.is_empty() && self.phrases.is_empty()
    }

    pub fn parts(&self) -> usize {
        self.terms.len() + self.fragments.len() + self.phrases.len()
    }

    /// FTS5 phrases to AND together: one per term, the words of each fragment and each quoted phrase.
    pub fn fts_words(&self) -> Vec<Vec<String>> {
        let mut out: Vec<Vec<String>> = self.terms.iter().map(|term| vec![term.clone()]).collect();
        for fragment in &self.fragments {
            let parts = words(fragment);
            if !parts.is_empty() {
                out.push(parts);
            }
        }
        out.extend(self.phrases.iter().cloned());
        out
    }
}

pub fn lexical_query(raw: &str) -> LexicalQuery {
    let phrases: Vec<Vec<String>> = PHRASE_RE
        .captures_iter(raw)
        .map(|caps| words(caps.get(1).map_or("", |m| m.as_str())))
        .filter(|phrase| !phrase.is_empty())
        .collect();
    let rest = PHRASE_RE.replace_all(raw, " ");
    let typed: Vec<String> = QUERY_WORD_RE
        .find_iter(&rest)
        .map(|m| m.as_str().trim_matches(SEPARATORS).to_lowercase())
        .filter(|token| !token.is_empty())
        .collect();
    let mut fragments: Vec<String> = Vec::new();
    let mut singles: Vec<String> = Vec::new();
    for token in &typed {
        let parts = words(token);
        if parts.len() > 1 {
            fragments.push(fold(token));
        } else if let Some(first) = parts.into_iter().next() {
            singles.push(first);
        }
    }
    let mut content: Vec<String> = singles
        .iter()
        .filter(|term| !STOP_WORDS.contains(term.as_str()))
        .cloned()
        .collect();
    if content.is_empty() && fragments.is_empty() && phrases.is_empty() {
        content = singles; // a query made only of stop words («the who») still searches for them
    }
    let terms = dedupe(content);
    let mut needle_candidates: Vec<String> = typed
        .iter()
        .filter(|token| {
            let folded = fold(token);
            terms.contains(&folded) || fragments.contains(&folded)
        })
        .cloned()
        .collect();
    needle_candidates.extend(phrases.iter().map(|phrase| phrase.join(" ")));
    LexicalQuery {
        terms,
        fragments: dedupe(fragments),
        phrases,
        needles: dedupe(needle_candidates),
    }
}

/// The word and its singular for a plain Spanish/English plural («facturas» → «factura», «bills» → «bill»).
fn variants(word: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    out.insert(word.to_string());
    let length = word.chars().count();
    if length > 3 && word.ends_with('s') {
        out.insert(word[..word.len() - 1].to_string());
        if length > 4 && word.ends_with("es") {
            out.insert(word[..word.len() - 2].to_string());
        }
    }
    out
}

/// 1 for a whole-word match (plural-insensitive), `PREFIX_CREDIT` for a prefix of at least `MIN_PREFIX_CHARS`
/// characters, else 0.
pub fn term_credit<S: AsRef<str>>(term: &str, text_words: &[S]) -> f64 {
    let wanted = variants(term);
    let long_enough = term.chars().count() >= MIN_PREFIX_CHARS;
    let mut best = 0.0;
    for word in text_words {
        let word = word.as_ref();
        if variants(word).iter().any(|variant| wanted.contains(variant)) {
            return 1.0;
        }
        if long_enough && word.starts_with(term) {
            best = PREFIX_CREDIT;
        }
    }
    best
}

fn phrase_in(phrase: &[String], text_words: &[String]) -> bool {
    let size = phrase.len();
    if size > text_words.len() {
        return false;
    }
    (0..=text_words.len() - size).any(|index| text_words[index..index + size] == *phrase)
}

/// The share of the query found in `text`, in [0, 1]: each term, fragment and phrase counts once.
pub fn match_score(query: &LexicalQuery, text: &str) -> f64 {
    if query.is_empty() || text.is_empty() {
        return 0.0;
    }
    let text_words = words(text);
    let folded = fold(text);
    let mut found: f64 = query.terms.iter().map(|term| term_credit(term, &text_words)).sum();
    found += query
        .fragments
        .iter()
        .filter(|fragment| folded.contains(fragment.as_str()))
        .count() as f64;
    found += query
        .phrases
        .iter()
        .filter(|phrase| phrase_in(phrase, &text_words))
        .count() as f64;
    found / query.parts() as f64
}

/// Substrings for a SQL `LIKE` prefilter of `match_score`: a superset of what can match (typed and folded forms,
/// singulars, fragments and the words of each phrase).
pub fn sql_needles(query: &LexicalQuery) -> Vec<String> {
    let mut out: Vec<String> = query.needles.iter().chain(query.fragments.iter()).cloned().collect();
    for term in &query.terms {
        out.extend(variants(term));
    }
    for phrase in &query.phrases {
        out.extend(phrase.iter().cloned());
    }
    dedupe(out.into_iter().filter(|needle| !needle.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strs(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn stop_words_are_dropped_from_scoring() {
        let query = lexical_query("facturas de la luz");
        assert_eq!(query.terms, strs(&["facturas", "luz"]));
        assert_eq!(
            lexical_query("the electricity bill of March").terms,
            strs(&["electricity", "bill", "march"])
        );
    }

    #[test]
    fn a_query_made_only_of_stop_words_still_searches_for_them() {
        assert_eq!(lexical_query("de la").terms, strs(&["de", "la"]));
    }

    #[test]
    fn a_quoted_phrase_keeps_its_stop_words_and_their_order() {
        let query = lexical_query("\"viaje a la playa\" agosto");
        assert_eq!(query.phrases, vec![strs(&["viaje", "a", "la", "playa"])]);
        assert_eq!(query.terms, strs(&["agosto"]));
        assert_eq!(match_score(&query, "Notas: viaje a la playa en agosto"), 1.0);
        assert_eq!(match_score(&query, "La playa: viaje en agosto"), 0.5);
    }

    #[test]
    fn stop_words_do_not_match_inside_names() {
        let query = lexical_query("facturas de luz");
        assert_eq!(match_score(&query, "ideas-regalos-navidad.txt"), 0.0);
        assert_eq!(match_score(&query, "endesa-recibo-abril.png"), 0.0);
        assert_eq!(match_score(&query, "factura-luz-enero-2026.pdf"), 1.0);
    }

    #[test]
    fn prefixes_need_four_characters_and_count_half() {
        assert_eq!(MIN_PREFIX_CHARS, 4);
        assert_eq!(term_credit("car", &words("receta-pasta-carbonara.pdf")), 0.0);
        assert_eq!(term_credit("car", &words("car-insurance.pdf")), 1.0);
        assert_eq!(term_credit("carb", &words("receta-pasta-carbonara.pdf")), PREFIX_CREDIT);
        assert_eq!(term_credit("bill", &words("billete-tren.pdf")), PREFIX_CREDIT);
        assert_eq!(term_credit("bill", &words("water-bill.pdf")), 1.0);
        assert_eq!(term_credit("bills", &words("water-bill.pdf")), 1.0);
    }

    #[test]
    fn matching_ignores_case_and_accents() {
        assert_eq!(fold("Reunión AÑO"), "reunion ano");
        assert_eq!(
            match_score(&lexical_query("reunión"), "notas-reunion-presupuesto.pdf"),
            1.0
        );
        assert_eq!(match_score(&lexical_query("REUNION"), "Reunión de equipo"), 1.0);
    }

    #[test]
    fn typed_name_fragments_match_as_substrings() {
        let query = lexical_query("recibo-abril");
        assert_eq!(query.fragments, strs(&["recibo-abril"]));
        assert!(query.terms.is_empty());
        assert_eq!(match_score(&query, "endesa-recibo-abril.png"), 1.0);
        assert_eq!(match_score(&lexical_query("IMG_2210"), "IMG_2210.jpg"), 1.0);
        assert_eq!(
            match_score(&lexical_query("endesa-recibo-abril.png"), "endesa-recibo-abril.png"),
            1.0
        );
    }

    #[test]
    fn sql_needles_cover_every_possible_match() {
        let query = lexical_query("Facturas de \"la luz\" recibo-abril");
        let needles = sql_needles(&query);
        let has = |value: &str| needles.iter().any(|needle| needle == value);
        assert!(has("facturas") && has("factura"));
        assert!(has("recibo-abril") && has("luz"));
        assert!(!has("de"));
    }

    #[test]
    fn fts_words_and_one_phrase_per_part() {
        let query = lexical_query("contraseña del wifi \"de la playa\" IMG_2210");
        assert_eq!(
            query.fts_words(),
            vec![
                strs(&["contrasena"]),
                strs(&["wifi"]),
                strs(&["img", "2210"]),
                strs(&["de", "la", "playa"])
            ]
        );
    }

    #[test]
    fn python_string_helpers() {
        assert_eq!(casefold("Straße ΣΑΣ"), "strasse σασ");
        assert_eq!(py_splitlines("a\r\nb\nc"), vec!["a", "b", "c"]);
        assert_eq!(py_splitlines("a\n"), vec!["a"]);
        assert_eq!(py_split_whitespace("  a \t b\n"), vec!["a", "b"]);
        assert!(py_isdigit('²') && py_isdigit('7') && !py_isdigit('½'));
        assert!(py_isalpha('ñ') && !py_isalpha('\u{0303}'));
        assert!(is_symbol_category('👍') && !is_symbol_category('€'));
    }
}

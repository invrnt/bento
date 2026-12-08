//! Port of `bento/domain/search_parser.py`.

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use once_cell::sync::Lazy;
use regex::Regex;

use crate::search_terms::{PY_WORD_CLASS, py_isdigit, py_strip};
use crate::str_enum;

str_enum! {
    pub enum QueryIntent {
        General = "general",
        Document = "document",
        Scene = "scene",
        Date = "date",
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedSearchQuery {
    pub raw_text: String,
    pub tokens: Vec<String>,
    pub intent: QueryIntent,
    pub date_from: Option<DateTime<Utc>>,
    pub date_to: Option<DateTime<Utc>>,
}

impl ParsedSearchQuery {
    pub fn has_text(&self) -> bool {
        !self.tokens.is_empty()
    }
}

pub const DOCUMENT_TERMS: &[&str] = &[
    "cedula",
    "factura",
    "contrato",
    "pasaporte",
    "recibo",
    "invoice",
    "receipt",
    "contract",
    "passport",
    "documento",
    "pdf",
    "doc",
    "docx",
    "xls",
    "xlsx",
    "txt",
];

pub const SCENE_TERMS: &[&str] = &[
    "playa",
    "cielo",
    "montana",
    "paisaje",
    "persona",
    "carro",
    "comida",
    "atardecer",
    "sunset",
    "beach",
    "mountain",
    "landscape",
    "people",
    "person",
    "photo",
    "image",
    "scene",
    "blue",
    "red",
    "verde",
];

/// Month names in Python dict order: the first name found (in this order, not in text order) wins.
pub const MONTHS: &[(&str, u32)] = &[
    ("enero", 1),
    ("january", 1),
    ("febrero", 2),
    ("february", 2),
    ("marzo", 3),
    ("march", 3),
    ("abril", 4),
    ("april", 4),
    ("mayo", 5),
    ("may", 5),
    ("junio", 6),
    ("june", 6),
    ("julio", 7),
    ("july", 7),
    ("agosto", 8),
    ("august", 8),
    ("septiembre", 9),
    ("setiembre", 9),
    ("september", 9),
    ("octubre", 10),
    ("october", 10),
    ("noviembre", 11),
    ("november", 11),
    ("diciembre", 12),
    ("december", 12),
];

static TOKEN_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(&format!(r"[{PY_WORD_CLASS}@.\-]+")).expect("valid token regex"));
static EMAIL_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b[^@\s]+@[^@\s]+\.[^@\s]+\b").expect("valid email regex"));
static DOCUMENT_NAME_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(&format!(r"(?i)\b[{PY_WORD_CLASS}\-]+\.(pdf|docx?|xlsx?|txt|csv)\b")).expect("valid name regex")
});
static ISO_DATE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"\b(20[0-9]{2}|19[0-9]{2})-(0[1-9]|1[0-2])-(0[1-9]|[12][0-9]|3[01])\b").expect("valid date regex")
});
static YEAR_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b(20[0-9]{2}|19[0-9]{2})\b").expect("valid year regex"));
static MONTH_RES: Lazy<Vec<(Regex, u32)>> = Lazy::new(|| {
    MONTHS
        .iter()
        .map(|(name, month)| {
            let pattern = format!(r"\b{}\s+(20[0-9]{{2}}|19[0-9]{{2}})\b", regex::escape(name));
            (Regex::new(&pattern).expect("valid month regex"), *month)
        })
        .collect()
});

pub fn parse_search_query(raw_text: &str) -> ParsedSearchQuery {
    let normalized = py_strip(raw_text).to_string();
    let tokens = tokens(&normalized);
    let (date_from, date_to) = date_range(&normalized);
    let intent = intent(&normalized, &tokens, date_from.is_some());
    ParsedSearchQuery {
        raw_text: normalized,
        tokens,
        intent,
        date_from,
        date_to,
    }
}

fn tokens(value: &str) -> Vec<String> {
    const STRIP: &[char] = &['.', '_', '-'];
    TOKEN_RE
        .find_iter(value)
        .map(|m| m.as_str().trim_matches(STRIP))
        .filter(|token| !token.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn intent(raw_text: &str, tokens: &[String], has_date: bool) -> QueryIntent {
    let lowered = raw_text.to_lowercase();
    if has_date {
        return QueryIntent::Date;
    }
    let is_document_term = |token: &String| DOCUMENT_TERMS.contains(&token.as_str());
    if tokens.iter().any(is_document_term) {
        return QueryIntent::Document;
    }
    if lowered.chars().any(py_isdigit) || EMAIL_RE.is_match(&lowered) || DOCUMENT_NAME_RE.is_match(&lowered) {
        return QueryIntent::Document;
    }
    let scene_terms = tokens
        .iter()
        .filter(|token| SCENE_TERMS.contains(&token.as_str()))
        .count();
    if scene_terms > 0 || (tokens.len() >= 3 && !tokens.iter().any(is_document_term)) {
        return QueryIntent::Scene;
    }
    QueryIntent::General
}

fn utc(year: i32, month: u32, day: u32, hour: u32, minute: u32, second: u32, micro: u32) -> Option<DateTime<Utc>> {
    let date = NaiveDate::from_ymd_opt(year, month, day)?;
    let naive = date.and_hms_micro_opt(hour, minute, second, micro)?;
    Some(Utc.from_utc_datetime(&naive))
}

fn date_range(raw_text: &str) -> (Option<DateTime<Utc>>, Option<DateTime<Utc>>) {
    let lowered = raw_text.to_lowercase();
    if let Some(caps) = ISO_DATE_RE.captures(&lowered) {
        let part = |index: usize| {
            caps.get(index)
                .and_then(|m| m.as_str().parse::<u32>().ok())
                .unwrap_or(0)
        };
        // An impossible day (2026-02-31) makes Python raise; here the query keeps looking for a month or year.
        if let Some(start) = utc(part(1) as i32, part(2), part(3), 0, 0, 0, 0) {
            let end = utc(part(1) as i32, part(2), part(3), 23, 59, 59, 999_999);
            return (Some(start), end);
        }
    }
    for (pattern, month) in MONTH_RES.iter() {
        if let Some(caps) = pattern.captures(&lowered)
            && let Some(year) = caps.get(1).and_then(|m| m.as_str().parse::<i32>().ok())
        {
            let (start, end) = month_range(year, *month);
            return (start, end);
        }
    }
    if let Some(caps) = YEAR_RE.captures(&lowered)
        && let Some(year) = caps.get(1).and_then(|m| m.as_str().parse::<i32>().ok())
    {
        return (utc(year, 1, 1, 0, 0, 0, 0), utc(year, 12, 31, 23, 59, 59, 999_999));
    }
    (None, None)
}

fn month_range(year: i32, month: u32) -> (Option<DateTime<Utc>>, Option<DateTime<Utc>>) {
    let next_month_start = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)
    };
    let last_day = next_month_start
        .and_then(|date| date.pred_opt())
        .map_or(28, |date| chrono::Datelike::day(&date));
    (
        utc(year, month, 1, 0, 0, 0, 0),
        utc(year, month, last_day, 23, 59, 59, 999_999),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_intent_parses_document_scene_and_dates() {
        let document = parse_search_query("factura 123 cedula user@example.com");
        assert_eq!(document.intent, QueryIntent::Document);

        let scene = parse_search_query("playa con cielo azul");
        assert_eq!(scene.intent, QueryIntent::Scene);

        let dated = parse_search_query("marzo 2026");
        assert_eq!(dated.intent, QueryIntent::Date);
        assert_eq!(
            dated.date_from,
            Some(Utc.with_ymd_and_hms(2026, 3, 1, 0, 0, 0).unwrap())
        );
        assert_eq!(dated.date_to, utc(2026, 3, 31, 23, 59, 59, 999_999));
    }

    #[test]
    fn iso_dates_and_years() {
        let iso = parse_search_query("fotos 2025-02-28");
        assert_eq!(iso.date_from, utc(2025, 2, 28, 0, 0, 0, 0));
        assert_eq!(iso.date_to, utc(2025, 2, 28, 23, 59, 59, 999_999));
        let year = parse_search_query("viaje 1999");
        assert_eq!(year.date_from, utc(1999, 1, 1, 0, 0, 0, 0));
        assert_eq!(year.date_to, utc(1999, 12, 31, 23, 59, 59, 999_999));
        assert_eq!(
            parse_search_query("febrero 2024").date_to,
            utc(2024, 2, 29, 23, 59, 59, 999_999)
        );
        assert_eq!(parse_search_query("hola").intent, QueryIntent::General);
        assert_eq!(parse_search_query("  _Hola_ mundo- ").tokens, vec!["hola", "mundo"]);
        assert_eq!(parse_search_query("notas.pdf").intent, QueryIntent::Document);
    }
}

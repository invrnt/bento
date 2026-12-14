use chrono::{DateTime, Utc};

use crate::search_parser::QueryIntent;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScoreWeights {
    pub text: f64,
    pub vector: f64,
    pub metadata: f64,
    pub recency: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ScoreParts {
    pub text: f64,
    pub vector: f64,
    pub metadata: f64,
    pub recency: f64,
}

const fn weights(text: f64, vector: f64, metadata: f64, recency: f64) -> ScoreWeights {
    ScoreWeights {
        text,
        vector,
        metadata,
        recency,
    }
}

/// Text-only search uses these without `vector`, renormalised (`weights_for_intent`).
pub const WEIGHTS_BY_INTENT: [(QueryIntent, ScoreWeights); 4] = [
    (QueryIntent::General, weights(0.55, 0.20, 0.15, 0.10)),
    (QueryIntent::Document, weights(0.50, 0.05, 0.35, 0.10)),
    (QueryIntent::Scene, weights(0.25, 0.55, 0.10, 0.10)),
    (QueryIntent::Date, weights(0.30, 0.05, 0.20, 0.45)),
];

/// With smart search: vector evidence is already floored and spread to [0, 1] (`semantic_strength`), so it can
/// weigh as much as text. Tuned with real-model hybrid ranking runs
/// (`docs/research/measurements/smart-search-relevance-calibration-2026-11-27.md`).
pub const HYBRID_WEIGHTS_BY_INTENT: [(QueryIntent, ScoreWeights); 4] = [
    (QueryIntent::General, weights(0.35, 0.45, 0.10, 0.10)),
    (QueryIntent::Document, weights(0.40, 0.20, 0.30, 0.10)),
    (QueryIntent::Scene, weights(0.30, 0.50, 0.10, 0.10)),
    (QueryIntent::Date, weights(0.25, 0.20, 0.15, 0.40)),
];

/// With smart search, text evidence found only in a file, folder or album name counts this much of the same
/// evidence in the file's own text (a name is a few words; a body match is the content).
pub const NAME_ONLY_TEXT_WEIGHT: f64 = 0.5;

/// A folder or album has no content to compare, so its name is all the evidence there is: the share of the query
/// found in the name counts this much of its score, and how recent it is the rest (`collection_score`).
pub const COLLECTION_NAME_WEIGHT: f64 = 0.9;

fn lookup(table: &[(QueryIntent, ScoreWeights); 4], intent: QueryIntent) -> ScoreWeights {
    table
        .iter()
        .find(|(key, _)| *key == intent)
        .map(|(_, value)| *value)
        .unwrap_or(table[0].1)
}

pub fn weights_for_intent(intent: QueryIntent, vector_available: bool) -> ScoreWeights {
    if vector_available {
        return lookup(&HYBRID_WEIGHTS_BY_INTENT, intent);
    }
    let base = lookup(&WEIGHTS_BY_INTENT, intent);
    let total = base.text + base.metadata + base.recency;
    if total <= 0.0 {
        return weights(1.0, 0.0, 0.0, 0.0);
    }
    weights(base.text / total, 0.0, base.metadata / total, base.recency / total)
}

/// Text evidence with smart search on: `text` is the FTS score normalised to the best FTS hit, `name` the share of
/// the query found in a name; both count `NAME_ONLY_TEXT_WEIGHT` unless the file's own text matched.
pub fn hybrid_text_score(text: f64, name: f64, body_matched: bool) -> f64 {
    let weight = if body_matched { 1.0 } else { NAME_ONLY_TEXT_WEIGHT };
    text.max(name) * weight
}

pub fn fuse_scores(parts: ScoreParts, weights: ScoreWeights) -> f64 {
    clamp(parts.text) * weights.text
        + clamp(parts.vector) * weights.vector
        + clamp(parts.metadata) * weights.metadata
        + clamp(parts.recency) * weights.recency
}

/// The score of a folder or album found by its name (`name` is the share of the query found in it): a folder
/// named like the query ranks above the files that merely mention it, with or without smart search.
pub fn collection_score(name: f64, recency: f64) -> f64 {
    clamp(name) * COLLECTION_NAME_WEIGHT + clamp(recency) * (1.0 - COLLECTION_NAME_WEIGHT)
}

pub fn recency_score(now: DateTime<Utc>, item_date: Option<DateTime<Utc>>) -> f64 {
    let Some(item_date) = item_date else {
        return 0.0;
    };
    let days = (now - item_date).num_days().max(0);
    1.0 / (1.0 + (days as f64 / 365.0))
}

/// `value` clamped to `[0.0, 1.0]`.
fn clamp(value: f64) -> f64 {
    value.min(1.0).max(0.0)
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    #[test]
    fn weights_boost_document_text_metadata_and_scene_vectors() {
        let document = weights_for_intent(QueryIntent::Document, true);
        let scene = weights_for_intent(QueryIntent::Scene, true);
        assert!(document.text > document.vector);
        assert!(document.metadata > document.vector);
        assert!(scene.vector > scene.text);
    }

    #[test]
    fn fusion_omits_vector_weight_when_embeddings_disabled() {
        let w = weights_for_intent(QueryIntent::Scene, false);
        assert_eq!(w.vector, 0.0);
        assert!(((w.text + w.metadata + w.recency) - 1.0).abs() < 1e-6);
        let score = fuse_scores(
            ScoreParts {
                text: 0.5,
                vector: 1.0,
                metadata: 0.5,
                recency: 0.0,
            },
            ScoreWeights {
                text: 0.4,
                vector: 0.0,
                metadata: 0.4,
                recency: 0.2,
            },
        );
        assert_eq!(score, 0.4);
    }

    #[test]
    fn recency_score_prefers_recent_assets() {
        let now = Utc.with_ymd_and_hms(2026, 6, 1, 0, 0, 0).unwrap();
        let recent = recency_score(now, Some(Utc.with_ymd_and_hms(2026, 5, 31, 0, 0, 0).unwrap()));
        let older = recency_score(now, Some(Utc.with_ymd_and_hms(2025, 6, 1, 0, 0, 0).unwrap()));
        assert!(recent > older);
        assert_eq!(recency_score(now, None), 0.0);
    }

    #[test]
    fn collection_named_like_the_query_outranks_fused_content_scores() {
        let hybrid = weights_for_intent(QueryIntent::General, true);
        // A file whose text and meaning both match well, but not perfectly.
        let file = fuse_scores(
            ScoreParts {
                text: 0.8,
                vector: 0.8,
                metadata: 0.6,
                recency: 1.0,
            },
            hybrid,
        );
        assert!(collection_score(1.0, 0.0) > file);
        // Half the query in the name is weaker than that file.
        assert!(collection_score(0.5, 1.0) < file);
        assert_eq!(collection_score(0.0, 0.0), 0.0);
    }

    #[test]
    fn hybrid_text_score_halves_name_only_evidence() {
        assert_eq!(hybrid_text_score(0.4, 0.8, false), 0.4);
        assert_eq!(hybrid_text_score(0.4, 0.8, true), 0.8);
    }
}

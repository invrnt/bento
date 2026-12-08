//! Port of `bento/domain/sync_index.py`.
//!
//! `asset_index` op fields (OCR text, embeddings) and the size cap that fits them into a sync op.

use serde_json::{Map, Value};

use crate::smart_search::legacy_space_id;
use crate::sync_codec::encode_vector;
use crate::vault::canonical_json;

const LOG_TARGET: &str = "bento.sync.asset_index";

pub const KIB: usize = 1024;
/// `asset_index` fields larger than this (canonical JSON) are cut down before they are recorded or published.
pub const MAX_INDEX_OP_BYTES: usize = 1024 * KIB;
/// Encoded JSON budget of `ocr_text`, and separately of all `pdf_pages`, once a field set is cut down.
pub const MAX_INDEX_TEXT_BYTES: usize = 512 * KIB;

pub fn ocr_fields(ocr_text: &str, pdf_pages: &[(i64, String)], language: Option<&str>) -> Map<String, Value> {
    let pages: Vec<Value> = pdf_pages
        .iter()
        .map(|(page, text)| {
            let mut item = Map::new();
            item.insert("page".into(), Value::from(*page));
            item.insert("text".into(), Value::from(text.as_str()));
            Value::Object(item)
        })
        .collect();
    let mut fields = Map::new();
    fields.insert("ocr_text".into(), Value::from(ocr_text));
    fields.insert("pdf_pages".into(), Value::Array(pages));
    fields.insert("language".into(), language.map_or(Value::Null, Value::from));
    fit_index_fields(&fields, MAX_INDEX_OP_BYTES)
}

fn map_size(fields: &Map<String, Value>) -> usize {
    // Cloning into a `Value` keeps `canonical_json` the single encoder of the wire format.
    canonical_json(&Value::Object(fields.clone())).len()
}

/// `asset_index` fields that fit the sync op cap: OCR text beyond the text budget is left out.
pub fn fit_index_fields(fields: &Map<String, Value>, max_bytes: usize) -> Map<String, Value> {
    let mut fitted = fields.clone();
    if map_size(&fitted) <= max_bytes {
        return fitted;
    }
    if let Some(Value::Object(embedding)) = fitted.get("embedding")
        && embedding.contains_key("chunks")
    {
        // Peers that miss the extra chunks still get chunk 0 (`vector_b64_f32`).
        let trimmed: Map<String, Value> = embedding
            .iter()
            .filter(|(key, _)| key.as_str() != "chunks")
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        fitted.insert("embedding".into(), Value::Object(trimmed));
        if map_size(&fitted) <= max_bytes {
            tracing::info!(
                target: LOG_TARGET,
                "Left the extra embedding chunks out of an asset_index op to fit the sync size cap"
            );
            return fitted;
        }
    }
    let budget = MAX_INDEX_TEXT_BYTES.min(max_bytes / 2);
    if let Some(Value::String(text)) = fitted.get("ocr_text") {
        let cut = cut_text(text, budget);
        fitted.insert("ocr_text".into(), Value::String(cut));
    }
    if let Some(Value::Array(pages)) = fitted.get("pdf_pages") {
        let cut = cut_pages(pages, budget);
        fitted.insert("pdf_pages".into(), Value::Array(cut));
    }
    tracing::info!(target: LOG_TARGET, "Cut the OCR text of an asset_index op to the sync size cap");
    fitted
}

fn encoded_size(value: &Value) -> usize {
    canonical_json(value).len()
}

fn text_size(text: &str) -> usize {
    encoded_size(&Value::from(text))
}

/// Longest prefix (in characters, like Python slicing) whose JSON string (quotes included) takes at most `budget`
/// bytes.
fn cut_text(text: &str, budget: usize) -> String {
    if text_size(text) <= budget {
        return text.to_string();
    }
    // Byte offset of the end of each character prefix: `ends[n]` is the end of `text[:n]`.
    let ends: Vec<usize> = std::iter::once(0)
        .chain(text.char_indices().map(|(at, c)| at + c.len_utf8()))
        .collect();
    let char_count = ends.len() - 1;
    let (mut low, mut high) = (0, char_count.min(budget));
    while low < high {
        let middle = (low + high).div_ceil(2);
        if text_size(&text[..ends[middle]]) <= budget {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    text[..ends[low]].to_string()
}

fn cut_pages(pages: &[Value], budget: usize) -> Vec<Value> {
    let mut kept: Vec<Value> = Vec::new();
    let mut used = 2; // the list brackets
    for page in pages {
        let separator = usize::from(!kept.is_empty());
        let size = encoded_size(page) + separator;
        if used + size <= budget {
            kept.push(page.clone());
            used += size;
            continue;
        }
        if let Value::Object(item) = page
            && let Some(Value::String(text)) = item.get("text")
        {
            let mut empty = item.clone();
            empty.insert("text".into(), Value::from(""));
            let room = budget as i64 - used as i64 - (encoded_size(&Value::Object(empty.clone())) + separator) as i64;
            if room > 0 {
                empty.insert("text".into(), Value::String(cut_text(text, room as usize + 2)));
                kept.push(Value::Object(empty));
            }
        }
        break;
    }
    kept
}

/// The synced embedding of an asset in one space.
///
/// `space` is the embedding space id (`legacy:<provider>/<dims>` when the caller predates spaces). Peers index the
/// vectors only when it equals their active space. `vector_b64_f32` is the first chunk, for peers that read one
/// vector; `chunks` (when there is more than one) carries every chunk with its page.
pub fn embedding_fields(
    provider: &str,
    dimensions: i64,
    vector: &[f64],
    space: Option<&str>,
    chunks: Option<&[Vec<f64>]>,
    pages: Option<&[Option<i64>]>,
) -> Map<String, Value> {
    let space = match space {
        Some(space) if !space.is_empty() => space.to_string(),
        _ => legacy_space_id(provider, dimensions),
    };
    let first = match chunks {
        Some([first, ..]) => first.as_slice(),
        _ => vector,
    };
    let mut embedding = Map::new();
    embedding.insert("provider".into(), Value::from(provider));
    embedding.insert("dimensions".into(), Value::from(dimensions));
    embedding.insert("space".into(), Value::from(space));
    embedding.insert("vector_b64_f32".into(), Value::from(encode_vector(first)));
    if let Some(chunks) = chunks
        && chunks.len() > 1
    {
        let pages = pages.unwrap_or(&[]);
        let items: Vec<Value> = chunks
            .iter()
            .enumerate()
            .map(|(index, chunk)| {
                let mut item = Map::new();
                item.insert("chunk_no".into(), Value::from(index as i64));
                item.insert(
                    "page".into(),
                    pages.get(index).copied().flatten().map_or(Value::Null, Value::from),
                );
                item.insert("vector_b64_f32".into(), Value::from(encode_vector(chunk)));
                Value::Object(item)
            })
            .collect();
        embedding.insert("chunks".into(), Value::Array(items));
    }
    let mut fields = Map::new();
    fields.insert("embedding".into(), Value::Object(embedding));
    fields
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::smart_search::space_id_for;
    use crate::sync_codec::decode_vector;

    fn encoded(value: &Value) -> usize {
        canonical_json(value).len()
    }

    fn space() -> String {
        space_id_for("embeddinggemma-2-q8_0", "6ea3e3a309d12a4779cfda98b8c19800d2d5da71", 4)
    }

    #[test]
    fn small_index_fields_are_kept_as_they_are() {
        let fields = ocr_fields(
            "Total factura",
            &[(1, "Total".into()), (2, "factura".into())],
            Some("es"),
        );
        assert_eq!(
            Value::Object(fields),
            json!({
                "ocr_text": "Total factura",
                "pdf_pages": [{"page": 1, "text": "Total"}, {"page": 2, "text": "factura"}],
                "language": "es",
            })
        );
    }

    #[test]
    fn huge_ocr_text_is_cut_to_the_text_budget_keeping_page_order() {
        // JSON escaping makes it bigger than its characters.
        let page = "línea con \"comillas\" y saltos\n".repeat(12_000);
        let pages: Vec<(i64, String)> = (1..=8).map(|number| (number, format!("p{number} {page}"))).collect();
        let text = pages
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let fields = ocr_fields(&text, &pages, None);

        assert!(encoded(&fields["ocr_text"]) <= MAX_INDEX_TEXT_BYTES);
        assert!(fields["ocr_text"].as_str().unwrap().starts_with("p1 línea"));
        assert!(encoded(&fields["pdf_pages"]) <= MAX_INDEX_TEXT_BYTES);
        let kept = fields["pdf_pages"].as_array().unwrap();
        let numbers: Vec<i64> = kept.iter().map(|item| item["page"].as_i64().unwrap()).collect();
        assert_eq!(numbers, (1..=kept.len() as i64).collect::<Vec<_>>());
        assert!(1 < kept.len() && kept.len() < pages.len());
        assert_eq!(
            kept[0]["text"].as_str().unwrap(),
            pages[0].1,
            "pages that fit are kept whole"
        );
        let last = &pages[kept.len() - 1].1;
        let cut = kept[kept.len() - 1]["text"].as_str().unwrap();
        assert!(
            last.starts_with(cut) && cut.chars().count() < last.chars().count(),
            "the page at the budget is cut"
        );
        let whole = Value::Object(fields.clone());
        assert!(encoded(&whole) <= MAX_INDEX_OP_BYTES + 1024);
        // Still valid JSON after cutting inside escapes.
        serde_json::from_slice::<Value>(&canonical_json(&whole)).unwrap();
    }

    #[test]
    fn fields_without_text_keep_their_embedding() {
        let fields = json!({"embedding": {"provider": "mock", "dimensions": 2, "vector_b64_f32": "AAAAAAAAgD8"}});
        let fields = fields.as_object().unwrap();
        assert_eq!(&fit_index_fields(fields, MAX_INDEX_OP_BYTES), fields);
    }

    #[test]
    fn oversized_text_is_cut_to_half_the_cap() {
        let fields = json!({"ocr_text": "x".repeat(3 * MAX_INDEX_OP_BYTES), "pdf_pages": []});
        let fitted = fit_index_fields(fields.as_object().unwrap(), MAX_INDEX_OP_BYTES);
        assert_eq!(encoded(&fitted["ocr_text"]), MAX_INDEX_TEXT_BYTES);
        assert!(encoded(&Value::Object(fitted)) <= MAX_INDEX_OP_BYTES);
    }

    #[test]
    fn cut_text_counts_characters_and_escapes() {
        assert_eq!(cut_text("ñandú", 100), "ñandú");
        // `"ñ"` is 4 bytes; `"ña"` is 5.
        assert_eq!(cut_text("ñandú", 5), "ña");
        assert_eq!(cut_text("\"\"\"", 6), "\"\"");
        assert_eq!(cut_text("abc", 1), "");
    }

    #[test]
    fn the_synced_embedding_carries_its_space() {
        let fields = embedding_fields("managed", 4, &[1.0, 0.0, 0.0, 0.0], Some(&space()), None, None);
        let embedding = &fields["embedding"];
        assert_eq!(embedding["space"], json!(space()));
        assert_eq!(embedding["provider"], json!("managed"));
        assert_eq!(embedding["dimensions"], json!(4));
        assert_eq!(
            decode_vector(embedding["vector_b64_f32"].as_str().unwrap(), 4).unwrap(),
            vec![1.0, 0.0, 0.0, 0.0]
        );
        assert!(embedding.get("chunks").is_none());
    }

    #[test]
    fn callers_without_a_space_send_their_legacy_space() {
        let fields = embedding_fields("mock", 2, &[0.0, 1.0], None, None, None);
        assert_eq!(fields["embedding"]["space"], json!("legacy:mock/2"));
        let empty = embedding_fields("mock", 2, &[0.0, 1.0], Some(""), None, None);
        assert_eq!(empty["embedding"]["space"], json!("legacy:mock/2"));
    }

    #[test]
    fn every_chunk_travels_with_its_page_and_chunk_zero_stays_readable_by_old_peers() {
        let chunks = vec![
            vec![1.0, 0.0, 0.0, 0.0],
            vec![0.0, 1.0, 0.0, 0.0],
            vec![0.0, 0.0, 1.0, 0.0],
        ];
        let pages = [Some(1), Some(1), Some(2)];
        let fields = embedding_fields("managed", 4, &chunks[0], Some(&space()), Some(&chunks), Some(&pages));
        let embedding = &fields["embedding"];
        assert_eq!(
            decode_vector(embedding["vector_b64_f32"].as_str().unwrap(), 4).unwrap(),
            chunks[0]
        );
        let items = embedding["chunks"].as_array().unwrap();
        let shape: Vec<(i64, i64)> = items
            .iter()
            .map(|item| (item["chunk_no"].as_i64().unwrap(), item["page"].as_i64().unwrap()))
            .collect();
        assert_eq!(shape, vec![(0, 1), (1, 1), (2, 2)]);
        let vectors: Vec<Vec<f64>> = items
            .iter()
            .map(|item| decode_vector(item["vector_b64_f32"].as_str().unwrap(), 4).unwrap())
            .collect();
        assert_eq!(vectors, chunks);
    }

    #[test]
    fn missing_pages_are_null() {
        let chunks = vec![vec![1.0, 0.0], vec![0.0, 1.0]];
        let fields = embedding_fields("mock", 2, &chunks[0], None, Some(&chunks), None);
        assert_eq!(fields["embedding"]["chunks"][1]["page"], Value::Null);
    }

    #[test]
    fn extra_chunks_are_left_out_before_the_op_outgrows_the_cap() {
        let chunks: Vec<Vec<f64>> = (0..4)
            .map(|i| (0..4).map(|j| if i == j { 1.0 } else { 0.0 }).collect())
            .collect();
        let fields = embedding_fields("managed", 4, &chunks[0], Some(&space()), Some(&chunks), None);
        let fitted = fit_index_fields(&fields, 200);
        assert!(fitted["embedding"].get("chunks").is_none());
        assert_eq!(fitted["embedding"]["space"], json!(space()));
        assert_eq!(
            fitted["embedding"]["vector_b64_f32"],
            fields["embedding"]["vector_b64_f32"]
        );
    }
}

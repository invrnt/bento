//! Deterministic OpenAPI export for clients generated at build time (Android DTOs, `android-runtime.md` §8).
//!
//! The engine does not derive the schema from its handlers: the checked-in contract
//! (`apps/engine/contracts/openapi.json`) is the source of truth the routes are written
//! against, so it is embedded and re-rendered here. Keys are sorted and the output ends with a newline, so the same
//! build always yields byte-identical output and CI can fail on a stale snapshot.

use std::io::Write;

use serde_json::Value;

/// The embedded contract, unparsed.
pub const CONTRACT_JSON: &str = include_str!("../../../contracts/openapi.json");

/// The contract as JSON (title `Bento`, version `0.0.0`, as the checked-in contract has it).
pub fn contract_schema() -> Value {
    serde_json::from_str(CONTRACT_JSON).unwrap_or_else(|error| {
        tracing::error!("embedded OpenAPI contract is not valid JSON: {error}");
        Value::Object(serde_json::Map::new())
    })
}

/// `openapi_schema()`: the schema the export writes.
pub fn openapi_schema() -> Value {
    contract_schema()
}

/// `json.dumps(schema, indent=2, sort_keys=True, ensure_ascii=False) + "\n"`.
pub fn render(schema: &Value) -> String {
    // serde_json's `Map` is a `BTreeMap` (no `preserve_order`), so keys come out sorted.
    let sorted = sort_keys(schema);
    let mut text = serde_json::to_string_pretty(&sorted).unwrap_or_else(|_| "{}".to_string());
    text.push('\n');
    text
}

fn sort_keys(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|left, right| left.0.cmp(right.0));
            Value::Object(
                entries
                    .into_iter()
                    .map(|(key, value)| (key.clone(), sort_keys(value)))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.iter().map(sort_keys).collect()),
        other => other.clone(),
    }
}

/// Writes the rendered schema to `stream` (stdout when None); returns the exit code.
pub fn main(stream: Option<&mut dyn Write>) -> i32 {
    let text = render(&openapi_schema());
    let result = match stream {
        Some(stream) => stream.write_all(text.as_bytes()),
        None => std::io::stdout().lock().write_all(text.as_bytes()),
    };
    if result.is_ok() { 0 } else { 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_is_deterministic_and_newline_terminated() {
        let first = render(&openapi_schema());
        let second = render(&openapi_schema());
        assert_eq!(first, second);
        assert!(first.ends_with("}\n"));
        let schema = openapi_schema();
        assert_eq!(schema["info"]["title"], "Bento");
        for path in ["/api/assets/{asset_id}/content", "/api/assets/{asset_id}/playback"] {
            assert!(
                schema["paths"]
                    .as_object()
                    .is_some_and(|paths| paths.contains_key(path)),
                "{path}"
            );
        }
        let asset = &schema["components"]["schemas"]["AssetResponse"]["properties"];
        assert!(asset.get("playback_url").is_some());
    }

    #[test]
    fn render_sorts_keys_and_keeps_unicode() {
        let value = serde_json::json!({"b": 1, "a": {"d": "ñ", "c": []}});
        assert_eq!(
            render(&value),
            "{\n  \"a\": {\n    \"c\": [],\n    \"d\": \"ñ\"\n  },\n  \"b\": 1\n}\n"
        );
    }

    #[test]
    fn main_writes_the_schema() {
        let mut buffer = Vec::new();
        assert_eq!(main(Some(&mut buffer)), 0);
        assert_eq!(String::from_utf8(buffer).unwrap(), render(&openapi_schema()));
    }
}

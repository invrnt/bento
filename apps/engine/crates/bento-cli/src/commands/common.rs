//! Helpers shared by command handlers: target resolution of paths, pagination, batches, item rendering, plus the
//! small JSON helpers (key access, truthiness, display text).

use std::collections::HashMap;

use serde_json::{Map, Value};

use crate::commands::space_scope::chosen_space_id;
use crate::context::Context;
use crate::errors::{CliError, EXIT_PARTIAL, EXIT_USAGE};
use crate::i18n::display_str;
use crate::output::{Output, human_date, human_size};
use crate::paths::{BentoRef, join_path, parse_ref};

pub const PATHS_BATCH: usize = 500;

// JSON helpers ---------------------------------------------------------------------------------

/// Truthiness of a JSON value (null, false, zero and empty values are false).
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|float| float != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// `data.get(key)` that treats a missing key and JSON `null` alike.
pub fn get<'a>(data: &'a Value, key: &str) -> Option<&'a Value> {
    data.get(key).filter(|value| !value.is_null())
}

/// `data.get(key)` that is truthy.
pub fn get_truthy<'a>(data: &'a Value, key: &str) -> Option<&'a Value> {
    data.get(key).filter(|value| truthy(value))
}

/// `str(data[key])` when present and not null.
pub fn get_str(data: &Value, key: &str) -> Option<String> {
    get(data, key).map(display_str)
}

/// `data.get(key) or default` rendered with `str()`.
pub fn str_or(data: &Value, key: &str, default: &str) -> String {
    get_truthy(data, key).map_or_else(|| default.to_owned(), display_str)
}

/// `dict(value or {})`: the object, or an empty map for anything else.
pub fn obj(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// `list(data.get(key) or [])`.
pub fn list(data: &Value, key: &str) -> Vec<Value> {
    data.get(key).and_then(Value::as_array).cloned().unwrap_or_default()
}

/// A JSON object from `(key, value)` pairs in order.
pub fn map_of(pairs: Vec<(&str, Value)>) -> Map<String, Value> {
    pairs.into_iter().map(|(key, value)| (key.to_owned(), value)).collect()
}

/// `{**left, **right}`: keys of `right` replace those of `left` in place; new keys go last.
pub fn merged(mut left: Map<String, Value>, right: Map<String, Value>) -> Map<String, Value> {
    for (key, value) in right {
        left.insert(key, value);
    }
    left
}

/// `Value::String` shorthand.
pub fn s(text: impl Into<String>) -> Value {
    Value::String(text.into())
}

/// `Option<String>` → JSON string or null.
pub fn opt(text: Option<String>) -> Value {
    text.map_or(Value::Null, Value::String)
}

/// A table cell: `""` for null, else the display text.
pub fn cell(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(value) => display_str(value),
    }
}

/// A `fields` value: `None` for a missing/null value (rendered as `-`), otherwise `str(value)`.
pub fn field(value: Option<&Value>) -> Option<String> {
    match value {
        None | Some(Value::Null) => None,
        Some(value) => Some(display_str(value)),
    }
}

// Resolution ----------------------------------------------------------------------------------

/// `GET /drive/resolve` → `ResolvedItem {kind, path, folder, asset, breadcrumbs}`.
pub async fn resolve(ctx: &mut Context, text: &str) -> Result<Map<String, Value>, CliError> {
    let reference = parse_ref(text)?;
    resolve_ref(ctx, &reference).await
}

/// `resolve` for an already parsed reference.
pub async fn resolve_ref(ctx: &mut Context, reference: &BentoRef) -> Result<Map<String, Value>, CliError> {
    let space = chosen_space_id(ctx).await?;
    resolve_ref_in(ctx, reference, space).await
}

/// `resolve_ref` in a space other than the one of `--space`; `None` leaves it to the engine.
pub async fn resolve_ref_in(
    ctx: &mut Context,
    reference: &BentoRef,
    space: Option<String>,
) -> Result<Map<String, Value>, CliError> {
    let params = map_of(vec![("path", s(reference.text.clone())), ("space", opt(space))]);
    let data = ctx
        .api()
        .await?
        .get("/drive/resolve", Some(Value::Object(params)))
        .await?;
    match data {
        Value::Object(map) => Ok(map),
        _ => Err(CliError::new(
            "unexpected_response",
            "Unexpected response from /drive/resolve",
            Map::new(),
            Some(1),
        )),
    }
}

/// The id of a resolved folder or asset; `None` for the root.
pub fn item_id(resolved: &Map<String, Value>) -> Option<String> {
    let kind = resolved.get("kind").and_then(Value::as_str);
    let section = match kind {
        Some("folder") => resolved.get("folder"),
        Some("asset") => resolved.get("asset"),
        _ => None,
    }?;
    if !truthy(section) {
        return None;
    }
    Some(section.get("id").map_or_else(|| "None".to_owned(), display_str))
}

/// Like `resolve`, but the item must be the root or a folder (`not_a_folder`, exit 4).
pub async fn resolve_folder(ctx: &mut Context, text: &str) -> Result<Map<String, Value>, CliError> {
    let reference = parse_ref(text)?;
    resolve_folder_ref(ctx, &reference).await
}

/// `resolve_folder` for an already parsed reference.
pub async fn resolve_folder_ref(ctx: &mut Context, reference: &BentoRef) -> Result<Map<String, Value>, CliError> {
    require_folder(resolve_ref(ctx, reference).await?)
}

/// `not_a_folder` (exit 4) unless the resolved item is the root or a folder.
pub fn require_folder(resolved: Map<String, Value>) -> Result<Map<String, Value>, CliError> {
    let kind = resolved.get("kind").and_then(Value::as_str);
    if !matches!(kind, Some("root" | "folder")) {
        let details = map_of(vec![("path", resolved.get("path").cloned().unwrap_or(Value::Null))]);
        return Err(CliError::new(
            "not_a_folder",
            "The path is a file, not a folder",
            details,
            None,
        ));
    }
    Ok(resolved)
}

pub fn folder_id_of(resolved: &Map<String, Value>) -> Option<String> {
    if resolved.get("kind").and_then(Value::as_str) != Some("folder") {
        return None;
    }
    let folder = resolved.get("folder").filter(|value| truthy(value))?;
    Some(folder.get("id").map_or_else(|| "None".to_owned(), display_str))
}

/// `POST /drive/paths` in batches; unknown ids are left out.
pub async fn paths_for(ctx: &mut Context, ids: &[String]) -> Result<HashMap<String, String>, CliError> {
    let mut unique: Vec<String> = Vec::new();
    for item in ids {
        if !item.is_empty() && !unique.contains(item) {
            unique.push(item.clone());
        }
    }
    let mut found = HashMap::new();
    for chunk in unique.chunks(PATHS_BATCH) {
        let body = serde_json::json!({ "ids": chunk });
        let data = ctx.api().await?.post("/drive/paths", Some(body)).await?;
        if let Some(paths) = data.get("paths").and_then(Value::as_object) {
            for (key, value) in paths {
                found.insert(key.clone(), display_str(value));
            }
        }
    }
    Ok(found)
}

// Pagination ----------------------------------------------------------------------------------

/// Fetch one page, or every page when `follow`; returns (items, next_cursor, last page).
pub async fn pages(
    ctx: &mut Context,
    path: &str,
    params: Map<String, Value>,
    follow: bool,
    key: &str,
) -> Result<(Vec<Value>, Value, Map<String, Value>), CliError> {
    let mut items = Vec::new();
    let mut cursor = params.get("cursor").cloned().unwrap_or(Value::Null);
    loop {
        let mut query = params.clone();
        query.insert("cursor".to_owned(), cursor.clone());
        let page = ctx.api().await?.get(path, Some(Value::Object(query))).await?;
        let last = match page {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        if let Some(Value::Array(found)) = last.get(key) {
            items.extend(found.iter().cloned());
        }
        cursor = last.get("next_cursor").cloned().unwrap_or(Value::Null);
        if !follow || !truthy(&cursor) {
            return Ok((items, cursor, last));
        }
    }
}

/// Every item of a cursor-paginated list.
pub async fn iterate(
    ctx: &mut Context,
    path: &str,
    params: Map<String, Value>,
    key: &str,
) -> Result<Vec<Value>, CliError> {
    let mut items = Vec::new();
    let mut cursor = Value::Null;
    loop {
        let mut query = params.clone();
        query.insert("cursor".to_owned(), cursor.clone());
        let page = ctx.api().await?.get(path, Some(Value::Object(query))).await?;
        if !page.is_object() {
            return Ok(items);
        }
        if let Some(Value::Array(found)) = page.get(key) {
            items.extend(found.iter().cloned());
        }
        cursor = page.get("next_cursor").cloned().unwrap_or(Value::Null);
        if !truthy(&cursor) {
            return Ok(items);
        }
    }
}

// Batches -------------------------------------------------------------------------------------

/// Result of one batch input: the input text and the item (or the error) its action produced.
pub type BatchResult = (String, Result<Map<String, Value>, CliError>);

/// One input: errors propagate with their own exit code. Several: per-item results, exit 7 on any failure.
///
/// The caller runs the action for each input (in order) and passes the outcomes; an action callback
/// would not work because async closures that borrow `ctx` do not compose.
pub fn run_batch<H>(
    ctx: &mut Context,
    results: Vec<BatchResult>,
    human: H,
    extra: Option<Map<String, Value>>,
) -> Result<i32, CliError>
where
    H: Fn(&mut Output, &Value),
{
    let extra = extra.unwrap_or_default();
    if results.len() == 1 {
        let (_, outcome) = results.into_iter().next().expect("one result");
        let item = outcome?;
        let mut document = map_of(vec![("items", Value::Array(vec![Value::Object(item)]))]);
        document = merged(document, extra);
        let document = Value::Object(document);
        ctx.out.result(&document, |out, data| {
            if let Some(first) = data
                .get("items")
                .and_then(Value::as_array)
                .and_then(|items| items.first())
            {
                human(out, first);
            }
        });
        return Ok(0);
    }
    let mut items = Vec::new();
    let mut failed: i64 = 0;
    for (input, outcome) in results {
        match outcome {
            Ok(item) => items.push(Value::Object(item)),
            Err(error) => {
                failed += 1;
                let error_json = error.to_json().get("error").cloned().unwrap_or(Value::Null);
                items.push(Value::Object(map_of(vec![
                    ("input", s(input)),
                    ("status", s("failed")),
                    ("error", error_json),
                ])));
            }
        }
    }
    let document = merged(
        map_of(vec![("items", Value::Array(items)), ("failed", Value::from(failed))]),
        extra,
    );
    let document = Value::Object(document);
    ctx.out.result(&document, |out, data| {
        for item in data.get("items").and_then(Value::as_array).cloned().unwrap_or_default() {
            if item.get("status").and_then(Value::as_str) == Some("failed") {
                let error = item.get("error").cloned().unwrap_or(Value::Null);
                let code = error.get("code").map(display_str).unwrap_or_default();
                let message = error.get("message").map(display_str).unwrap_or_default();
                let details = error
                    .get("details")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                let input = item.get("input").map(display_str).unwrap_or_default();
                let text = out.t.error_message(&code, &message, &details);
                out.line(&format!("✗ {input}: {text}"));
            } else {
                human(out, &item);
            }
        }
    });
    Ok(if failed > 0 { EXIT_PARTIAL } else { 0 })
}

// Rendering -----------------------------------------------------------------------------------

/// `DriveItemResponse` plus `path`.
pub fn drive_item(entry: &Value, parent_path: &str) -> Value {
    let mut map = entry.as_object().cloned().unwrap_or_default();
    let name = entry.get("name").map(display_str).unwrap_or_default();
    map.insert("path".to_owned(), s(join_path(parent_path, &name)));
    Value::Object(map)
}

pub fn kind_label(out: &Output, kind: Option<&str>) -> String {
    match kind {
        Some(kind) if !kind.is_empty() => out.t.t(&format!("kind.{kind}")),
        _ => "-".to_owned(),
    }
}

/// `kind_label` for a JSON value (`str()` of non-strings, `-` for null/empty).
pub fn kind_label_value(out: &Output, kind: Option<&Value>) -> String {
    match kind.filter(|value| truthy(value)) {
        Some(value) => kind_label(out, Some(&display_str(value))),
        None => "-".to_owned(),
    }
}

pub fn size_text(out: &Output, value: Option<&Value>) -> String {
    let size = value.and_then(|value| if value.is_boolean() { None } else { value.as_i64() });
    human_size(size, out.lang())
}

pub fn date_text(value: Option<&Value>) -> String {
    human_date(value.and_then(Value::as_str))
}

/// A compact `{id, kind, path}` for results.
pub fn resolved_summary(resolved: &Map<String, Value>) -> Map<String, Value> {
    map_of(vec![
        ("id", opt(item_id(resolved))),
        ("kind", resolved.get("kind").cloned().unwrap_or(Value::Null)),
        ("path", resolved.get("path").cloned().unwrap_or(Value::Null)),
    ])
}

/// A value from a flag, or a TTY prompt; otherwise a usage error (non-interactive by default).
pub fn require_value(
    ctx: &mut Context,
    value: Option<String>,
    prompt_key: &str,
    flag: &str,
    secret: bool,
) -> Result<String, CliError> {
    if let Some(value) = value.filter(|value| !value.is_empty()) {
        return Ok(value);
    }
    if ctx.out.interactive() && !ctx.out.json_mode {
        let question = ctx.t.t(prompt_key);
        let answer = ctx.out.prompt(&question, secret)?;
        if !answer.is_empty() {
            return Ok(answer);
        }
    }
    Err(CliError::new(
        "usage_error",
        &format!("Missing value: pass {flag}"),
        map_of(vec![("flag", s(flag))]),
        Some(EXIT_USAGE),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn as_map(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap()
    }

    #[test]
    fn item_ids_follow_the_kind() {
        let folder = as_map(json!({"kind": "folder", "folder": {"id": "f1"}, "asset": null}));
        assert_eq!(item_id(&folder), Some("f1".into()));
        assert_eq!(folder_id_of(&folder), Some("f1".into()));
        let asset = as_map(json!({"kind": "asset", "folder": null, "asset": {"id": "a1"}}));
        assert_eq!(item_id(&asset), Some("a1".into()));
        assert_eq!(folder_id_of(&asset), None);
        let root = as_map(json!({"kind": "root", "path": "/"}));
        assert_eq!(item_id(&root), None);
        assert_eq!(
            resolved_summary(&root),
            as_map(json!({"id": null, "kind": "root", "path": "/"}))
        );
    }

    #[test]
    fn drive_items_gain_their_path() {
        let entry = json!({"id": "x", "name": "a/b"});
        assert_eq!(drive_item(&entry, "/Docs")["path"], json!("/Docs/a\\/b"));
        assert_eq!(drive_item(&entry, "/")["path"], json!("/a\\/b"));
    }

    #[test]
    fn truthiness_follows_json_rules() {
        assert!(!truthy(&json!(null)));
        assert!(!truthy(&json!("")));
        assert!(!truthy(&json!(0)));
        assert!(!truthy(&json!([])));
        assert!(!truthy(&json!({})));
        assert!(truthy(&json!("x")));
        assert!(truthy(&json!(1)));
    }

    #[test]
    fn merged_replaces_in_place_and_appends() {
        let left = as_map(json!({"a": 1, "b": 2}));
        let right = as_map(json!({"b": 3, "c": 4}));
        let result = merged(left, right);
        assert_eq!(Value::Object(result), json!({"a": 1, "b": 3, "c": 4}));
    }
}

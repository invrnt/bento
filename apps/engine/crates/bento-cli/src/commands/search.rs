//! find: name, metadata, OCR text and semantic search, with Bento paths in the results.

use std::collections::HashMap;

use serde_json::{Map, Value, json};

use crate::catalog::{ArgOptions, Command, arg};
use crate::commands::common::{folder_id_of, kind_label, pages, paths_for, resolve_folder};
use crate::commands::space_scope::{ALL, chosen_space_id, space_names};
use crate::context::Context;
use crate::errors::{CliError, usage};
use crate::output::Output;

pub const SEARCH_TYPES: [&str; 8] = [
    "asset",
    "folder",
    "photo",
    "video",
    "document",
    "pdf_page",
    "ocr_block",
    "album",
];

/// Display text of a value; a missing key reads as `None`.
fn display_str(value: Option<&Value>) -> String {
    value.map_or_else(|| "None".to_string(), crate::i18n::display_str)
}

/// `item.get("asset_id") or item.get("id")`.
fn item_key(item: &Value) -> String {
    match item.get("asset_id") {
        Some(Value::String(id)) if !id.is_empty() => id.clone(),
        Some(value) if !value.is_null() && value.as_str().is_none() => display_str(Some(value)),
        _ => display_str(item.get("id")),
    }
}

fn text_or(value: Option<&Value>, fallback: &str) -> String {
    match value {
        None | Some(Value::Null) => fallback.to_string(),
        Some(Value::String(text)) if text.is_empty() => fallback.to_string(),
        other => display_str(other),
    }
}

pub async fn find(ctx: &mut Context) -> Result<i32, CliError> {
    let within = ctx.flag_str("within").filter(|value| !value.is_empty());
    let query = ctx.flag_str("query").unwrap_or_default();
    let limit = ctx.flag_i64("limit").unwrap_or(50).clamp(1, 100);
    let follow = ctx.flag_bool("all");
    let space = chosen_space_id(ctx).await?;
    let everywhere = space.as_deref() == Some(ALL);
    if everywhere && within.is_some() {
        return Err(usage(&ctx.t.t("space.all_not_in_folder"), Map::new()));
    }
    let folder_id = match within {
        Some(path) => folder_id_of(&resolve_folder(ctx, &path).await?),
        None => None,
    };
    let mut params = Map::new();
    params.insert("q".into(), json!(query));
    params.insert("type".into(), json!(ctx.flag_str("type")));
    params.insert("folder_id".into(), json!(folder_id));
    params.insert("date_from".into(), json!(ctx.flag_str("date_from")));
    params.insert("date_to".into(), json!(ctx.flag_str("date_to")));
    params.insert("limit".into(), json!(limit));
    params.insert("space".into(), json!(space));
    let (items, next_cursor, last) = pages(ctx, "/search", params, follow, "items").await?;
    let ids: Vec<String> = items
        .iter()
        .filter(|item| item.get("type").and_then(Value::as_str) != Some("album"))
        .map(item_key)
        .collect();
    let known = if ids.is_empty() {
        Default::default()
    } else {
        paths_for(ctx, &ids).await?
    };
    let enriched: Vec<Value> = items
        .into_iter()
        .map(|item| {
            let path = known.get(&item_key(&item)).cloned();
            let mut entry = match item {
                Value::Object(map) => map,
                _ => Map::new(),
            };
            entry.insert("path".into(), json!(path));
            Value::Object(entry)
        })
        .collect();
    let facets = match last.get("facets") {
        Some(Value::Array(facets)) if !facets.is_empty() => Value::Array(facets.clone()),
        Some(Value::Object(facets)) if !facets.is_empty() => Value::Object(facets.clone()),
        _ => json!([]),
    };
    let mut document = Map::new();
    document.insert("query".into(), json!(query));
    document.insert("items".into(), Value::Array(enriched));
    document.insert("facets".into(), facets);
    document.insert("next_cursor".into(), json!(next_cursor));
    let names = if everywhere && !ctx.out.json_mode {
        Some(space_names(ctx).await?)
    } else {
        None
    };
    ctx.out
        .result(&Value::Object(document), |out, data| render(out, data, names.as_ref()));
    Ok(0)
}

/// `names` (`id → name`) adds the space of each result, when they come from all of them.
fn render(out: &mut Output, data: &Value, names: Option<&HashMap<String, String>>) {
    let t = out.t;
    let rows: Vec<Vec<String>> = data
        .get("items")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| {
                    let mut row = vec![
                        kind_label(out, item.get("type").and_then(Value::as_str)),
                        text_or(item.get("title"), ""),
                        text_or(item.get("path"), "-"),
                        text_or(item.get("reason"), ""),
                        format!("id:{}", item_key(item)),
                    ];
                    if let Some(names) = names {
                        let id = text_or(item.get("space_id"), "-");
                        row.push(names.get(&id).cloned().unwrap_or(id));
                    }
                    row
                })
                .collect()
        })
        .unwrap_or_default();
    let mut columns = vec!["type", "name", "path", "reason", "id"];
    if names.is_some() {
        columns.push("space");
    }
    let headers: Vec<String> = columns.iter().map(|name| t.t(&format!("col.{name}"))).collect();
    out.table(&headers, &rows, Some(&t.t("find.empty")));
    if data
        .get("next_cursor")
        .and_then(Value::as_str)
        .is_some_and(|cursor| !cursor.is_empty())
    {
        out.note(&t.t("ls.more"));
    }
}

pub fn commands() -> Vec<Command> {
    vec![Command {
        path: vec!["find"],
        summary_en: "Search by name, metadata, OCR text (and meaning when enabled)",
        summary_es: "Busca por nombre, metadatos, texto OCR (y significado si está activo)",
        runnable: true,
        args: vec![
            arg(
                &["query"],
                "Text to search",
                "Texto a buscar",
                ArgOptions {
                    nargs: Some("?"),
                    ..Default::default()
                },
            ),
            arg(
                &["--in"],
                "Only inside this folder",
                "Solo dentro de esta carpeta",
                ArgOptions {
                    dest: Some("within"),
                    metavar: Some("PATH"),
                    ..Default::default()
                },
            ),
            arg(
                &["--type"],
                "Result type",
                "Tipo de resultado",
                ArgOptions {
                    choices: Some(SEARCH_TYPES.to_vec()),
                    ..Default::default()
                },
            ),
            arg(
                &["--from"],
                "From date (YYYY-MM-DD)",
                "Desde la fecha (AAAA-MM-DD)",
                ArgOptions {
                    dest: Some("date_from"),
                    metavar: Some("DATE"),
                    ..Default::default()
                },
            ),
            arg(
                &["--to"],
                "Until date (YYYY-MM-DD)",
                "Hasta la fecha (AAAA-MM-DD)",
                ArgOptions {
                    dest: Some("date_to"),
                    metavar: Some("DATE"),
                    ..Default::default()
                },
            ),
            arg(
                &["--limit"],
                "Results per page (1-100)",
                "Resultados por página (1-100)",
                ArgOptions {
                    type_: Some("int"),
                    default: Some(json!(50)),
                    ..Default::default()
                },
            ),
            arg(
                &["--all"],
                "Follow cursors",
                "Sigue los cursores",
                ArgOptions {
                    action: Some("store_true"),
                    ..Default::default()
                },
            ),
        ],
        output: "SearchResults",
        hidden: false,
        default_child: None,
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_are_keyed_by_asset_id_then_id() {
        assert_eq!(item_key(&json!({"asset_id": "a1", "id": "r1"})), "a1");
        assert_eq!(item_key(&json!({"asset_id": null, "id": "r1"})), "r1");
        assert_eq!(item_key(&json!({"asset_id": "", "id": "r1"})), "r1");
    }

    #[test]
    fn empty_cells_use_fallbacks() {
        assert_eq!(text_or(None, "-"), "-");
        assert_eq!(text_or(Some(&json!("")), "-"), "-");
        assert_eq!(text_or(Some(&json!("/a")), "-"), "/a");
    }

    #[test]
    fn find_flags_keep_their_dests() {
        let all = commands();
        let dests: Vec<Option<&str>> = all[0].args.iter().map(|item| item.options.dest).collect();
        assert!(dests.contains(&Some("within")));
        assert!(dests.contains(&Some("date_from")));
        assert!(dests.contains(&Some("date_to")));
    }
}

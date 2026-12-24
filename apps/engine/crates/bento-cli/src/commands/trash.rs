//! List, restore, purge, empty.

use serde_json::{Map, Value, json};

use crate::catalog::{ArgOptions, Command, arg};
use crate::commands::common::{date_text, iterate, kind_label, pages, size_text};
use crate::commands::space_scope::{chosen_space, chosen_space_id, is_shared, safe_text, space_name, space_param};
use crate::context::Context;
use crate::errors::CliError;
use crate::output::Output;

/// Display text of a value; a missing key reads as `None`.
fn display_str(value: Option<&Value>) -> String {
    value.map_or_else(|| "None".to_string(), crate::i18n::display_str)
}

fn count_text(value: Option<&Value>) -> String {
    value
        .map(|value| display_str(Some(value)))
        .unwrap_or_else(|| "0".to_string())
}

pub async fn ls(ctx: &mut Context) -> Result<i32, CliError> {
    let all = ctx.flag_bool("all");
    let mut params = Map::new();
    params.insert("limit".into(), json!(if all { 200 } else { 50 }));
    params.insert("space".into(), space_param(ctx).await?);
    let (items, next_cursor, _) = pages(ctx, "/trash", params, all, "items").await?;
    ctx.out
        .result(&json!({"items": items, "next_cursor": next_cursor}), render_ls);
    Ok(0)
}

fn render_ls(out: &mut Output, data: &Value) {
    let t = out.t;
    // Only a shared space says who sent each item here.
    let deleted_by = |item: &Value| {
        item.get("deleted_by")
            .and_then(|who| who.get("name"))
            .and_then(Value::as_str)
            .map(safe_text)
    };
    let attributed = data
        .get("items")
        .and_then(Value::as_array)
        .is_some_and(|items| items.iter().any(|item| deleted_by(item).is_some()));
    let rows: Vec<Vec<String>> = data
        .get("items")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| {
                    let mut row = vec![
                        kind_label(out, item.get("type").and_then(Value::as_str)),
                        display_str(item.get("name")),
                        size_text(out, item.get("size_bytes")),
                        date_text(item.get("deleted_at")),
                        date_text(item.get("purge_at")),
                        format!("id:{}", display_str(item.get("id"))),
                    ];
                    if attributed {
                        row.push(deleted_by(item).unwrap_or_default());
                    }
                    row
                })
                .collect()
        })
        .unwrap_or_default();
    let mut columns = vec!["type", "name", "size", "deleted", "purge", "id"];
    if attributed {
        columns.push("deleted_by");
    }
    let headers: Vec<String> = columns.iter().map(|name| t.t(&format!("col.{name}"))).collect();
    out.table(&headers, &rows, Some(&t.t("trash.empty")));
    if data
        .get("next_cursor")
        .and_then(Value::as_str)
        .is_some_and(|cursor| !cursor.is_empty())
    {
        out.note(&t.t("ls.more"));
    }
}

fn trashed_id(entries: &[Value], id: &str) -> Result<String, CliError> {
    if entries
        .iter()
        .any(|entry| entry.get("id").and_then(Value::as_str) == Some(id))
    {
        return Ok(id.to_string());
    }
    let mut details = Map::new();
    details.insert("input".into(), json!(format!("id:{id}")));
    Err(CliError::new("trash_item_not_found", "Not in the trash", details, None))
}

/// Pure part of `_trash_ids`: match one input against the trashed entries.
pub fn match_trash_entry(entries: &[Value], value: &str) -> Result<String, CliError> {
    if entries
        .iter()
        .any(|entry| entry.get("id").and_then(Value::as_str) == Some(value))
    {
        return Ok(value.to_string());
    }
    let name = value.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    let matches: Vec<&Value> = entries
        .iter()
        .filter(|entry| entry.get("name").and_then(Value::as_str) == Some(name))
        .collect();
    if matches.is_empty() {
        let mut details = Map::new();
        details.insert("input".into(), json!(value));
        return Err(CliError::new("trash_item_not_found", "Not in the trash", details, None));
    }
    if matches.len() > 1 {
        let candidates: Vec<Value> = matches
            .iter()
            .map(|entry| {
                json!({
                    "id": entry.get("id").cloned().unwrap_or(Value::Null),
                    "kind": entry.get("type").cloned().unwrap_or(Value::Null),
                    "path": entry.get("name").cloned().unwrap_or(Value::Null),
                    "created_at": entry.get("deleted_at").cloned().unwrap_or(Value::Null),
                })
            })
            .collect();
        let mut details = Map::new();
        details.insert("input".into(), json!(value));
        details.insert("candidates".into(), Value::Array(candidates));
        return Err(CliError::new(
            "trash_item_ambiguous",
            "Several trashed items have this name; use id:",
            details,
            None,
        ));
    }
    Ok(display_str(matches[0].get("id")))
}

/// `id:X`, a bare id, or the name of a trashed item (trashed items have no path).
async fn trash_ids(ctx: &mut Context, values: &[String]) -> Result<Vec<String>, CliError> {
    let mut entries: Option<Vec<Value>> = None;
    let mut ids: Vec<String> = Vec::new();
    let space = chosen_space_id(ctx).await?;
    for value in values {
        // The routes take ids of any space: with `--space` they are looked up in the trash of that one.
        let by_id = value.strip_prefix("id:");
        if let Some(id) = by_id.filter(|_| space.is_none()) {
            ids.push(id.to_string());
            continue;
        }
        if entries.is_none() {
            let mut params = Map::new();
            params.insert("limit".into(), json!(200));
            params.insert("space".into(), json!(space));
            entries = Some(iterate(ctx, "/trash", params, "items").await?);
        }
        let entries = entries.as_deref().unwrap_or(&[]);
        ids.push(match by_id {
            Some(id) => trashed_id(entries, id)?,
            None => match_trash_entry(entries, value)?,
        });
    }
    Ok(ids)
}

pub async fn restore(ctx: &mut Context) -> Result<i32, CliError> {
    let inputs = ctx.flag_list("items");
    let ids = trash_ids(ctx, &inputs).await?;
    let data = ctx
        .api()
        .await?
        .post("/trash/restore", Some(json!({"ids": ids})))
        .await?;
    let document = json!({"restored": data.get("restored").cloned().unwrap_or(json!(0)), "ids": ids});
    ctx.out.result(&document, |out: &mut Output, doc: &Value| {
        let text = out
            .t
            .t_with("trash.restored", &[("count", count_text(doc.get("restored")))]);
        out.line(&text);
    });
    Ok(0)
}

fn render_purged(out: &mut Output, doc: &Value) {
    let text = out
        .t
        .t_with("trash.purged", &[("count", count_text(doc.get("purged")))]);
    out.line(&text);
    if doc.get("kept").and_then(Value::as_i64).unwrap_or(0) > 0 {
        let text = out.t.t_with("trash.kept", &[("count", count_text(doc.get("kept")))]);
        out.line(&text);
    }
}

pub async fn purge(ctx: &mut Context) -> Result<i32, CliError> {
    let inputs = ctx.flag_list("items");
    let ids = trash_ids(ctx, &inputs).await?;
    let question = ctx.t.t_with("trash.confirm_purge", &[("count", ids.len().to_string())]);
    ctx.require_confirmation("trash purge", &question)?;
    let data = ctx.api().await?.post("/trash/purge", Some(json!({"ids": ids}))).await?;
    ctx.out.result(&data, render_purged);
    Ok(0)
}

pub async fn empty(ctx: &mut Context) -> Result<i32, CliError> {
    let space = chosen_space(ctx).await?;
    let question = match space.as_ref().filter(|space| is_shared(space)) {
        Some(space) => ctx
            .t
            .t_with("trash.confirm_empty_space", &[("space", space_name(&ctx.t, space))]),
        None => ctx.t.t("trash.confirm_empty"),
    };
    ctx.require_confirmation("trash empty", &question)?;
    let params = json!({"space": space_param(ctx).await?});
    let data = ctx
        .api()
        .await?
        .request("POST", "/trash/empty", Some(params), None, None)
        .await?;
    ctx.out.result(&data, render_purged);
    Ok(0)
}

pub fn commands() -> Vec<Command> {
    let items_arg = |metavar: &'static str| {
        arg(
            &["items"],
            "id:<id> or name",
            "id:<id> o nombre",
            ArgOptions {
                nargs: Some("+"),
                metavar: Some(metavar),
                ..Default::default()
            },
        )
    };
    let command = |path: &[&'static str],
                   en: &'static str,
                   es: &'static str,
                   args: Vec<crate::catalog::Arg>,
                   output: &'static str| Command {
        path: path.to_vec(),
        summary_en: en,
        summary_es: es,
        runnable: true,
        args,
        output,
        hidden: false,
        default_child: None,
    };
    vec![
        Command {
            path: vec!["trash"],
            summary_en: "Trash (undo removals)",
            summary_es: "Papelera (deshacer borrados)",
            runnable: false,
            args: vec![],
            output: "Object",
            hidden: false,
            default_child: Some("ls"),
        },
        command(
            &["trash", "ls"],
            "List trashed items",
            "Lista lo que hay en la papelera",
            vec![arg(
                &["--all"],
                "Follow cursors",
                "Sigue los cursores",
                ArgOptions {
                    action: Some("store_true"),
                    ..Default::default()
                },
            )],
            "TrashList",
        ),
        command(
            &["trash", "restore"],
            "Restore items (id:, id, or trashed name)",
            "Restaura elementos (id:, id o nombre)",
            vec![items_arg("ID_OR_PATH")],
            "TrashRestore",
        ),
        command(
            &["trash", "purge"],
            "Delete items forever (needs --yes off a TTY)",
            "Borra para siempre (requiere --yes fuera de una terminal)",
            vec![items_arg("ID")],
            "TrashPurge",
        ),
        command(
            &["trash", "empty"],
            "Empty the trash forever (needs --yes off a TTY)",
            "Vacía la papelera para siempre (requiere --yes)",
            vec![],
            "TrashPurge",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries() -> Vec<Value> {
        vec![
            json!({"id": "a1", "type": "asset", "name": "foto.jpg", "deleted_at": "2026-01-01T00:00:00Z"}),
            json!({"id": "a2", "type": "asset", "name": "foto.jpg", "deleted_at": "2026-01-02T00:00:00Z"}),
            json!({"id": "f1", "type": "folder", "name": "Docs", "deleted_at": "2026-01-03T00:00:00Z"}),
        ]
    }

    #[test]
    fn bare_ids_and_names_resolve() {
        assert_eq!(match_trash_entry(&entries(), "a1").unwrap(), "a1");
        assert_eq!(match_trash_entry(&entries(), "/Fotos/Docs/").unwrap(), "f1");
    }

    #[test]
    fn ambiguous_names_list_candidates_with_exit_4() {
        let error = match_trash_entry(&entries(), "foto.jpg").unwrap_err();
        assert_eq!(error.code, "trash_item_ambiguous");
        assert_eq!(error.exit_code, 4);
        let candidates = error.details.get("candidates").and_then(Value::as_array).unwrap();
        assert_eq!(candidates.len(), 2);
        assert_eq!(
            candidates[0],
            json!({"id": "a1", "kind": "asset", "path": "foto.jpg", "created_at": "2026-01-01T00:00:00Z"})
        );
    }

    #[test]
    fn unknown_names_are_not_found_with_exit_3() {
        let error = match_trash_entry(&entries(), "nada.txt").unwrap_err();
        assert_eq!(error.code, "trash_item_not_found");
        assert_eq!(error.exit_code, 3);
        assert_eq!(error.details.get("input"), Some(&json!("nada.txt")));
    }
}

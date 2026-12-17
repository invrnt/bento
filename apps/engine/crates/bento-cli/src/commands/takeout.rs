//! `bento import takeout`: import a Google Takeout (Google Photos) export (`docs/api/takeout-import-contract.md`).
//! Prints the preview, starts the import and follows it until it ends; `--status`, `--pause`, `--resume`,
//! `--retry-failed` and `--cancel` act on an import already started.

use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::app::cli_version;
use crate::catalog::{ArgOptions, Command, arg};
use crate::client::BentoClient;
use crate::commands::backup::{expand_user, resolve_path};
use crate::context::Context;
use crate::errors::{CliError, usage};
use crate::i18n::display_str;
use crate::output::Output;

/// Seconds between progress polls (the contract's polling interval).
const POLL_SECONDS: f64 = 2.0;
/// The preview reads every zip's directory and JSON files: minutes on a slow USB disk.
const PREVIEW_TIMEOUT_SECONDS: f64 = 30.0 * 60.0;
/// Actions on an existing import: flag (dest) → route suffix.
const ACTIONS: &[(&str, &str)] = &[
    ("pause", "pause"),
    ("resume", "resume"),
    ("retry_failed", "retry-failed"),
    ("cancel", "cancel"),
];
/// Statuses that end the follow: finished, or waiting for the person.
const STOP_STATUSES: &[&str] = &["done", "cancelled", "failed", "paused", "source_missing"];

fn number(data: &Value, key: &str) -> i64 {
    data.get(key).and_then(Value::as_i64).unwrap_or(0)
}

fn status(data: &Value) -> String {
    data.get("status")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// Absolute paths as the engine wants them (the engine runs as another process, with another working directory).
fn absolute_paths(ctx: &Context) -> Vec<String> {
    ctx.flag_list("paths")
        .iter()
        .map(|path| resolve_path(&expand_user(path)).to_string_lossy().into_owned())
        .collect()
}

fn render_preview(out: &mut Output, preview: &Value) {
    let albums = preview.get("albums").and_then(Value::as_array).map_or(0, Vec::len);
    let line = out.t.t_with(
        "takeout.preview",
        &[
            ("photos", number(preview, "photos").to_string()),
            ("videos", number(preview, "videos").to_string()),
            ("albums", albums.to_string()),
            ("favorites", number(preview, "favorites").to_string()),
        ],
    );
    out.line(&line);
    let trash = number(preview, "skipped_trash");
    if trash > 0 {
        let line = out.t.t_with("takeout.preview_trash", &[("count", trash.to_string())]);
        out.line(&line);
    }
}

fn progress_line(out: &Output, import: &Value) -> String {
    let settled = ["imported", "duplicates", "failed", "skipped"]
        .iter()
        .map(|key| number(import, key))
        .sum::<i64>();
    out.t.t_with(
        "takeout.progress",
        &[
            ("done", settled.to_string()),
            ("total", number(import, "total").to_string()),
            ("imported", number(import, "imported").to_string()),
            ("duplicates", number(import, "duplicates").to_string()),
            ("failed", number(import, "failed").to_string()),
        ],
    )
}

fn render_result(out: &mut Output, import: &Value) {
    let line = progress_line(out, import);
    out.line(&line);
    let state = status(import);
    let id = import.get("id").map(display_str).unwrap_or_default();
    let reason = import.get("reason").and_then(Value::as_str).unwrap_or_default();
    // A reason the engine gave (disk full, not a Takeout, ...) says more than the bare status.
    let reason_key = format!("takeout.reason.{reason}");
    let reason_text = out.t.t_with(&reason_key, &[("id", id.clone())]);
    if !reason.is_empty() && reason_text != reason_key {
        out.line(&reason_text);
    } else {
        let key = format!("takeout.status.{state}");
        let text = out.t.t_with(&key, &[("id", id.clone())]);
        if text != key {
            out.line(&text);
        }
    }
    for error in import.get("errors").and_then(Value::as_array).into_iter().flatten() {
        out.line(&format!(
            "  {}: {}",
            display_str(error.get("path").unwrap_or(&Value::Null)),
            display_str(error.get("error").unwrap_or(&Value::Null))
        ));
    }
}

/// The action flag given (`--pause ID`, ...) and its id.
fn action(ctx: &Context) -> Result<Option<(&'static str, String)>, CliError> {
    let given: Vec<(&'static str, String)> = ACTIONS
        .iter()
        .filter_map(|(dest, route)| ctx.flag_str(dest).map(|id| (*route, id)))
        .collect();
    if given.len() > 1 {
        return Err(usage(
            "Use one of --pause, --resume, --retry-failed and --cancel at a time",
            Map::new(),
        ));
    }
    Ok(given.into_iter().next())
}

/// `--status` was given (with or without an id): absent it holds its `false` default.
fn status_flag(ctx: &Context) -> Option<Option<String>> {
    match ctx.args.get("status") {
        None | Some(Value::Bool(false)) => None,
        Some(Value::String(id)) => Some(Some(id.clone())),
        Some(_) => Some(None),
    }
}

pub async fn import_takeout(ctx: &mut Context) -> Result<i32, CliError> {
    let paths = absolute_paths(ctx);
    let action = action(ctx)?;
    let status_of = status_flag(ctx);
    let modes = usize::from(!paths.is_empty()) + usize::from(action.is_some()) + usize::from(status_of.is_some());
    if modes != 1 {
        return Err(usage(
            "Pass the Takeout paths, or one of --status, --pause, --resume, --retry-failed and --cancel",
            Map::new(),
        ));
    }
    let api = ctx.api().await?;
    if let Some(id) = status_of {
        let import = match id {
            Some(id) => api.get(&format!("/imports/takeout/{id}"), None).await?,
            None => {
                let listed = api.get("/imports/takeout", None).await?;
                let newest = listed
                    .get("imports")
                    .and_then(Value::as_array)
                    .and_then(|all| all.first());
                match newest {
                    Some(import) => import.clone(),
                    None => {
                        let empty = ctx.t.t("takeout.none");
                        ctx.out.result(&listed, |out, _| out.line(&empty));
                        return Ok(0);
                    }
                }
            }
        };
        ctx.out.result(&import, render_result);
        return Ok(0);
    }
    if let Some((route, id)) = action {
        let import = api.post(&format!("/imports/takeout/{id}/{route}"), None).await?;
        if matches!(route, "resume" | "retry-failed") {
            return follow(ctx, &api, import).await;
        }
        ctx.out.result(&import, render_result);
        return Ok(0);
    }
    let body = json!({ "paths": paths });
    // Only the preview reads the sources inside the request: give it the time a slow disk needs.
    let target = ctx.target().await?;
    let slow = BentoClient::new(
        &target.url,
        target.token.as_deref(),
        cli_version(),
        ctx.timeout().max(PREVIEW_TIMEOUT_SECONDS),
    )?;
    let preview = slow.post("/imports/takeout/preview", Some(body.clone())).await?;
    if ctx.flag_bool("preview") {
        ctx.out.result(&preview, render_preview);
        return Ok(0);
    }
    if !ctx.out.json_mode {
        render_preview(&mut ctx.out, &preview);
    }
    let import = api.post("/imports/takeout", Some(body)).await?;
    let id = import.get("id").map(display_str).unwrap_or_default();
    ctx.out.event("takeout_started", json!({ "id": id }));
    follow(ctx, &api, import).await
}

/// Polls the import until it ends or waits for the person; exit 0 only when it is `done`.
async fn follow(ctx: &mut Context, api: &BentoClient, mut import: Value) -> Result<i32, CliError> {
    let id = import.get("id").map(display_str).unwrap_or_default();
    let mut last = String::new();
    while !STOP_STATUSES.contains(&status(&import).as_str()) {
        let line = if status(&import) == "planning" {
            ctx.out.t.t("takeout.planning")
        } else {
            progress_line(&ctx.out, &import)
        };
        if line != last {
            ctx.out.note(&line);
            ctx.out.event("takeout_progress", import.clone());
            last = line;
        }
        tokio::time::sleep(Duration::from_secs_f64(POLL_SECONDS)).await;
        import = api.get(&format!("/imports/takeout/{id}"), None).await?;
    }
    ctx.out.result(&import, render_result);
    Ok(if status(&import) == "done" { 0 } else { 1 })
}

fn id_option() -> ArgOptions {
    ArgOptions {
        metavar: Some("ID"),
        ..Default::default()
    }
}

pub fn commands() -> Vec<Command> {
    vec![Command {
        path: vec!["import", "takeout"],
        summary_en: "Import a Google Takeout (Google Photos): zips or the extracted folder",
        summary_es: "Importa un Google Takeout (Google Fotos): los zip o la carpeta extraída",
        runnable: true,
        args: vec![
            arg(
                &["paths"],
                "takeout-*.zip files or one extracted folder",
                "Archivos takeout-*.zip o una carpeta extraída",
                ArgOptions {
                    nargs: Some("*"),
                    metavar: Some("PATH"),
                    ..Default::default()
                },
            ),
            arg(
                &["--status"],
                "Show an import (the newest without ID)",
                "Muestra una importación (la más reciente sin ID)",
                ArgOptions {
                    nargs: Some("?"),
                    metavar: Some("ID"),
                    default: Some(Value::Bool(false)),
                    ..Default::default()
                },
            ),
            arg(
                &["--pause"],
                "Pause an import (between two files)",
                "Pausa una importación (entre dos archivos)",
                id_option(),
            ),
            arg(
                &["--resume"],
                "Resume a paused import and follow it",
                "Reanuda una importación en pausa y la sigue",
                id_option(),
            ),
            arg(
                &["--retry-failed"],
                "Import again the files that failed and follow it",
                "Vuelve a importar los archivos con error y la sigue",
                id_option(),
            ),
            arg(
                &["--cancel"],
                "Cancel an import (what was imported stays)",
                "Cancela una importación (lo importado se queda)",
                id_option(),
            ),
            arg(
                &["--preview"],
                "Only show what would be imported",
                "Solo muestra lo que se importaría",
                ArgOptions {
                    action: Some("store_true"),
                    ..Default::default()
                },
            ),
        ],
        output: "TakeoutImport",
        hidden: false,
        default_child: None,
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_counts_every_settled_item() {
        let out = Output::new(false, false, crate::i18n::Translator::new("en"));
        let line = progress_line(
            &out,
            &json!({"total": 10, "imported": 4, "duplicates": 2, "failed": 1, "skipped": 1}),
        );
        assert!(line.starts_with("8/10"), "{line}");
    }
}

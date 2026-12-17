//! `bento import takeout`: import a Google Takeout (Google Photos) export (`docs/api/takeout-import-contract.md`).
//! Prints the preview, starts the import and follows it until it ends.

use std::time::Duration;

use serde_json::{Value, json};

use crate::catalog::{ArgOptions, Command, arg};
use crate::commands::backup::{expand_user, resolve_path};
use crate::context::Context;
use crate::errors::CliError;
use crate::i18n::display_str;
use crate::output::Output;

/// Seconds between progress polls (the contract's polling interval).
const POLL_SECONDS: f64 = 2.0;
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
    let key = format!("takeout.status.{state}");
    let text = out.t.t(&key);
    if text != key {
        out.line(&text);
    }
    for error in import.get("errors").and_then(Value::as_array).into_iter().flatten() {
        out.line(&format!(
            "  {}: {}",
            display_str(error.get("path").unwrap_or(&Value::Null)),
            display_str(error.get("error").unwrap_or(&Value::Null))
        ));
    }
}

pub async fn import_takeout(ctx: &mut Context) -> Result<i32, CliError> {
    let body = json!({ "paths": absolute_paths(ctx) });
    let api = ctx.api().await?;
    let preview = api.post("/imports/takeout/preview", Some(body.clone())).await?;
    if ctx.flag_bool("preview") {
        ctx.out.result(&preview, render_preview);
        return Ok(0);
    }
    if !ctx.out.json_mode {
        render_preview(&mut ctx.out, &preview);
    }
    let mut import = api.post("/imports/takeout", Some(body)).await?;
    let id = import.get("id").map(display_str).unwrap_or_default();
    ctx.out.event("takeout_started", json!({ "id": id }));
    let mut last = String::new();
    while !STOP_STATUSES.contains(&status(&import).as_str()) {
        let line = progress_line(&ctx.out, &import);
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
                    nargs: Some("+"),
                    metavar: Some("PATH"),
                    ..Default::default()
                },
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

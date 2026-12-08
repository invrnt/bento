//! Port of `bento/interfaces/cli/commands/sync.py`: sync, activity, jobs, reindex.

use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::catalog::{ArgOptions, Command, arg};
use crate::commands::common::date_text;
use crate::context::Context;
use crate::errors::CliError;
use crate::output::{Output, human_size};

pub const JOB_STATES: [&str; 5] = ["queued", "running", "succeeded", "failed", "retrying"];
pub const WATCH_INTERVAL: f64 = 2.0;

/// Python `str(value)`; a missing key reads as `None`.
fn py_str(value: Option<&Value>) -> String {
    value.map_or_else(|| "None".to_string(), crate::i18n::py_str)
}

fn truthy(value: Option<&Value>) -> bool {
    value.is_some_and(crate::commands::common::truthy)
}

fn object_of(value: Option<&Value>) -> Map<String, Value> {
    value.and_then(Value::as_object).cloned().unwrap_or_default()
}

pub fn render_sync(out: &mut Output, data: &Value) {
    let t = out.t;
    let mut pairs: Vec<(String, Option<String>)> = vec![
        (
            t.t("sync.state"),
            Some(t.t(&format!("sync.state.{}", py_str(data.get("state"))))),
        ),
        (
            t.t("sync.pending"),
            match data.get("pending_ops") {
                None | Some(Value::Null) => None,
                other => Some(py_str(other)),
            },
        ),
        (t.t("sync.last_push"), Some(date_text(data.get("last_push_at")))),
        (t.t("sync.last_pull"), Some(date_text(data.get("last_pull_at")))),
    ];
    if truthy(data.get("bootstrap")) {
        let bootstrap = object_of(data.get("bootstrap"));
        pairs.push((
            t.t("sync.bootstrap"),
            Some(format!(
                "{}/{}",
                py_str(bootstrap.get("done")),
                py_str(bootstrap.get("total"))
            )),
        ));
    }
    if truthy(data.get("waiting_until")) {
        pairs.push((t.t("sync.waiting_until"), Some(date_text(data.get("waiting_until")))));
    }
    if truthy(data.get("error")) {
        let error = object_of(data.get("error"));
        pairs.push((
            t.t("sync.error"),
            Some(t.error_message(
                error.get("code").and_then(Value::as_str).unwrap_or(""),
                error.get("message").and_then(Value::as_str).unwrap_or(""),
                &object_of(error.get("details")),
            )),
        ));
    }
    out.fields(&pairs);
}

pub async fn sync_status(ctx: &mut Context) -> Result<i32, CliError> {
    let data = ctx.api().await?.get("/sync/status", None).await?;
    ctx.out.result(&data, render_sync);
    Ok(0)
}

pub async fn sync_now(ctx: &mut Context) -> Result<i32, CliError> {
    let data = ctx.api().await?.post("/sync/now", None).await?;
    ctx.out.result(&data, |out: &mut Output, doc: &Value| {
        let key = if truthy(doc.get("accepted")) {
            "sync.requested"
        } else {
            "sync.local_only"
        };
        let text = out.t.t(key);
        out.line(&text);
    });
    Ok(0)
}

pub fn render_activity(out: &mut Output, data: &Value) {
    let t = out.t;
    let uploads = object_of(data.get("uploads"));
    let downloads = object_of(data.get("downloads"));
    out.line(&t.t(&format!("activity.summary.{}", py_str(data.get("summary")))));
    for (label, stats) in [
        (t.t("activity.uploads"), &uploads),
        (t.t("activity.downloads"), &downloads),
    ] {
        if truthy(stats.get("active")) || truthy(stats.get("queued")) {
            let eta_text = match stats.get("eta_seconds") {
                Some(Value::Number(number)) if number.is_i64() && number.as_i64().unwrap_or(0) > 0 => {
                    let eta = number.as_i64().unwrap_or(0) as f64;
                    // Python `round` uses banker's rounding.
                    let minutes = (eta / 60.0).round_ties_even().max(1.0) as i64;
                    format!(", ~{minutes} min")
                }
                _ => String::new(),
            };
            let count = |key: &str| {
                stats
                    .get(key)
                    .map(|value| py_str(Some(value)))
                    .unwrap_or_else(|| "0".to_string())
            };
            let size = |key: &str| human_size(stats.get(key).and_then(Value::as_i64), out.lang());
            let line = format!(
                "  {label}: {} + {} ({}/{}{eta_text})",
                count("active"),
                count("queued"),
                size("bytes_done"),
                size("bytes_total"),
            );
            out.line(&line);
        }
    }
    for item in data
        .get("attention")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
    {
        let text = format!("  ! {}", t.attention(&item));
        out.line(&text);
    }
}

pub async fn activity(ctx: &mut Context) -> Result<i32, CliError> {
    if !ctx.flag_bool("watch") {
        let data = ctx.api().await?.get("/activity", None).await?;
        ctx.out.result(&data, render_activity);
        return Ok(0);
    }
    // NDJSON snapshots in JSON mode; a refreshed summary for humans. Ctrl+C stops (exit 130).
    let mut previous: Option<Value> = None;
    loop {
        let snapshot = ctx.api().await?.get("/activity", None).await?;
        if previous.as_ref() != Some(&snapshot) {
            if ctx.out.json_mode {
                ctx.out.json_with(&snapshot, Some(true));
            } else {
                ctx.out.line(&format!("[{}]", chrono::Local::now().format("%H:%M:%S")));
                render_activity(&mut ctx.out, &snapshot);
            }
            previous = Some(snapshot);
        }
        tokio::time::sleep(Duration::from_secs_f64(WATCH_INTERVAL)).await;
    }
}

/// Python slices by characters: `(job.get("error") or "")[:60]`.
fn first_chars(text: &str, count: usize) -> String {
    text.chars().take(count).collect()
}

pub async fn jobs_ls(ctx: &mut Context) -> Result<i32, CliError> {
    let state = ctx.flag_str("state");
    let limit = ctx.flag_i64("limit").unwrap_or(50);
    let api = ctx.api().await?;
    let mut items: Vec<Value> = Vec::new();
    // `iterate` with an early stop: fetch pages only until the limit is reached.
    let mut cursor: Option<String> = None;
    'pages: loop {
        let page = api.get("/jobs", Some(json!({"limit": 200, "cursor": cursor}))).await?;
        let Some(page) = page.as_object() else { break };
        for job in page.get("items").and_then(Value::as_array).cloned().unwrap_or_default() {
            if state.is_none() || job.get("status").and_then(Value::as_str) == state.as_deref() {
                items.push(job);
            }
            if items.len() as i64 >= limit {
                break 'pages;
            }
        }
        cursor = page
            .get("next_cursor")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
            .map(str::to_string);
        if cursor.is_none() {
            break;
        }
    }
    ctx.out
        .result(&json!({"items": items}), |out: &mut Output, doc: &Value| {
            let t = out.t;
            let headers: Vec<String> = ["id", "type", "state", "attempts", "modified", "error"]
                .iter()
                .map(|name| t.t(&format!("col.{name}")))
                .collect();
            let rows: Vec<Vec<String>> = doc
                .get("items")
                .and_then(Value::as_array)
                .map(|jobs| {
                    jobs.iter()
                        .map(|job| {
                            vec![
                                py_str(job.get("id")),
                                py_str(job.get("type")),
                                py_str(job.get("status")),
                                format!("{}/{}", py_str(job.get("attempts")), py_str(job.get("max_attempts"))),
                                date_text(job.get("updated_at")),
                                first_chars(job.get("error").and_then(Value::as_str).unwrap_or(""), 60),
                            ]
                        })
                        .collect()
                })
                .unwrap_or_default();
            out.table(&headers, &rows, Some(&t.t("jobs.empty")));
        });
    Ok(0)
}

pub async fn jobs_retry(ctx: &mut Context) -> Result<i32, CliError> {
    let id = ctx.flag_str("id").unwrap_or_default();
    let job = ctx.api().await?.post(&format!("/jobs/{id}/retry"), None).await?;
    ctx.out.result(&job, |out: &mut Output, doc: &Value| {
        let text = out.t.t_with("jobs.retried", &[("id", py_str(doc.get("id")))]);
        out.line(&text);
    });
    Ok(0)
}

pub async fn reindex(ctx: &mut Context) -> Result<i32, CliError> {
    let data = ctx.api().await?.post("/admin/reindex", None).await?;
    ctx.out.result(&data, |out: &mut Output, doc: &Value| {
        let count = doc
            .get("enqueued")
            .map(|value| py_str(Some(value)))
            .unwrap_or_else(|| "0".to_string());
        let text = out.t.t_with("reindex.queued", &[("count", count)]);
        out.line(&text);
    });
    Ok(0)
}

fn group(path: &[&'static str], en: &'static str, es: &'static str, default_child: Option<&'static str>) -> Command {
    Command {
        path: path.to_vec(),
        summary_en: en,
        summary_es: es,
        runnable: false,
        args: vec![],
        output: "Object",
        hidden: false,
        default_child,
    }
}

fn runnable(
    path: &[&'static str],
    en: &'static str,
    es: &'static str,
    args: Vec<crate::catalog::Arg>,
    output: &'static str,
) -> Command {
    Command {
        path: path.to_vec(),
        summary_en: en,
        summary_es: es,
        runnable: true,
        args,
        output,
        hidden: false,
        default_child: None,
    }
}

pub fn commands() -> Vec<Command> {
    vec![
        group(
            &["sync"],
            "Sync between your devices",
            "Sincronización entre tus dispositivos",
            Some("status"),
        ),
        runnable(
            &["sync", "status"],
            "Sync state",
            "Estado de la sincronización",
            vec![],
            "SyncStatus",
        ),
        runnable(&["sync", "now"], "Sync now", "Sincroniza ahora", vec![], "SyncNow"),
        runnable(
            &["activity"],
            "Uploads, downloads and items needing attention",
            "Subidas, descargas y avisos",
            vec![arg(
                &["--watch"],
                "Keep watching (NDJSON with --json)",
                "Sigue mirando (NDJSON con --json)",
                ArgOptions {
                    action: Some("store_true"),
                    ..Default::default()
                },
            )],
            "Activity",
        ),
        group(&["jobs"], "Background jobs", "Tareas en segundo plano", Some("ls")),
        runnable(
            &["jobs", "ls"],
            "List background jobs",
            "Lista las tareas en segundo plano",
            vec![
                arg(
                    &["--state"],
                    "Only jobs in this state",
                    "Solo tareas en este estado",
                    ArgOptions {
                        choices: Some(JOB_STATES.to_vec()),
                        metavar: Some("S"),
                        ..Default::default()
                    },
                ),
                arg(
                    &["--limit"],
                    "Maximum jobs",
                    "Máximo de tareas",
                    ArgOptions {
                        type_: Some("int"),
                        default: Some(json!(50)),
                        ..Default::default()
                    },
                ),
            ],
            "JobList",
        ),
        runnable(
            &["jobs", "retry"],
            "Retry a failed job",
            "Reintenta una tarea fallida",
            vec![arg(
                &["id"],
                "Job id",
                "Id de la tarea",
                ArgOptions {
                    metavar: Some("ID"),
                    ..Default::default()
                },
            )],
            "Job",
        ),
        runnable(
            &["reindex"],
            "Rebuild search indexes in the background",
            "Reconstruye los índices de búsqueda",
            vec![],
            "Reindex",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_column_is_cut_by_characters() {
        let text = "é".repeat(80);
        assert_eq!(first_chars(&text, 60).chars().count(), 60);
        assert_eq!(first_chars("short", 60), "short");
    }

    #[test]
    fn python_round_is_bankers_rounding() {
        assert_eq!((150.0_f64 / 60.0).round_ties_even(), 2.0);
        assert_eq!((90.0_f64 / 60.0).round_ties_even(), 2.0);
        assert_eq!((30.0_f64 / 60.0).round_ties_even().max(1.0), 1.0);
    }

    #[test]
    fn groups_default_to_their_listing() {
        let all = commands();
        let find = |path: &[&str]| all.iter().find(|command| command.path == path).expect("command");
        assert_eq!(find(&["sync"]).default_child, Some("status"));
        assert_eq!(find(&["jobs"]).default_child, Some("ls"));
        assert!(find(&["reindex"]).runnable);
    }
}

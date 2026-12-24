//! Sync, activity, jobs, reindex. `index repair|cancel` (search index
//! repairs) is Rust engine only.

use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::catalog::{ArgOptions, Command, arg};
use crate::commands::common::{date_text, map_of};
use crate::commands::space_scope::space_param;
use crate::context::Context;
use crate::errors::CliError;
use crate::output::{Output, human_size};

pub const JOB_STATES: [&str; 5] = ["queued", "running", "succeeded", "failed", "retrying"];
pub const WATCH_INTERVAL: f64 = 2.0;

/// Display text of a value; a missing key reads as `None`.
fn display_str(value: Option<&Value>) -> String {
    value.map_or_else(|| "None".to_string(), crate::i18n::display_str)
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
            Some(t.t(&format!("sync.state.{}", display_str(data.get("state"))))),
        ),
        (
            t.t("sync.pending"),
            match data.get("pending_ops") {
                None | Some(Value::Null) => None,
                other => Some(display_str(other)),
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
                display_str(bootstrap.get("done")),
                display_str(bootstrap.get("total"))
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
    out.line(&t.t(&format!("activity.summary.{}", display_str(data.get("summary")))));
    for (label, stats) in [
        (t.t("activity.uploads"), &uploads),
        (t.t("activity.downloads"), &downloads),
    ] {
        if truthy(stats.get("active")) || truthy(stats.get("queued")) {
            let eta_text = match stats.get("eta_seconds") {
                Some(Value::Number(number)) if number.is_i64() && number.as_i64().unwrap_or(0) > 0 => {
                    let eta = number.as_i64().unwrap_or(0) as f64;
                    // Banker's rounding.
                    let minutes = (eta / 60.0).round_ties_even().max(1.0) as i64;
                    format!(", ~{minutes} min")
                }
                _ => String::new(),
            };
            let count = |key: &str| {
                stats
                    .get(key)
                    .map(|value| display_str(Some(value)))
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
    let params = Value::Object(map_of(vec![("space", space_param(ctx).await?)]));
    if !ctx.flag_bool("watch") {
        let data = ctx.api().await?.get("/activity", Some(params)).await?;
        ctx.out.result(&data, render_activity);
        return Ok(0);
    }
    // NDJSON snapshots in JSON mode; a refreshed summary for humans. Ctrl+C stops (exit 130).
    let mut previous: Option<Value> = None;
    loop {
        let snapshot = ctx.api().await?.get("/activity", Some(params.clone())).await?;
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

/// The first 60 characters of the job error (`""` when absent).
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
                                display_str(job.get("id")),
                                display_str(job.get("type")),
                                display_str(job.get("status")),
                                format!(
                                    "{}/{}",
                                    display_str(job.get("attempts")),
                                    display_str(job.get("max_attempts"))
                                ),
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
        let text = out.t.t_with("jobs.retried", &[("id", display_str(doc.get("id")))]);
        out.line(&text);
    });
    Ok(0)
}

pub async fn reindex(ctx: &mut Context) -> Result<i32, CliError> {
    let data = ctx.api().await?.post("/admin/reindex", None).await?;
    ctx.out.result(&data, |out: &mut Output, doc: &Value| {
        let count = doc
            .get("enqueued")
            .map(|value| display_str(Some(value)))
            .unwrap_or_else(|| "0".to_string());
        let text = out.t.t_with("reindex.queued", &[("count", count)]);
        out.line(&text);
    });
    Ok(0)
}

/// Rough duration for people: `<1 min`, `~12 min`, `~1 h 10 min`.
pub fn rough_duration(seconds: i64) -> String {
    let minutes = (seconds.max(0) + 59) / 60;
    match minutes {
        0 | 1 if seconds < 60 => "<1 min".to_string(),
        0..=59 => format!("~{minutes} min"),
        _ if minutes % 60 == 0 => format!("~{} h", minutes / 60),
        _ => format!("~{} h {} min", minutes / 60, minutes % 60),
    }
}

/// `bento index repair [--all]`: queue a search index repair (default: only what is missing). `--all` shows the
/// estimate first and asks for confirmation unless `--yes`. A repair of the same scope already in progress is
/// reported instead of queuing another.
pub async fn index_repair(ctx: &mut Context) -> Result<i32, CliError> {
    let all = ctx.flag_bool("all");
    let scope = if all { "all" } else { "missing_only" };
    if all {
        let estimate = ctx
            .api()
            .await?
            .get("/admin/reindex/estimate", Some(json!({"scope": "all"})))
            .await?;
        let files = display_str(estimate.get("files"));
        let time = estimate
            .get("estimated_seconds")
            .and_then(Value::as_i64)
            .map(rough_duration)
            .unwrap_or_else(|| "?".to_string());
        let text = ctx.t.t_with("index.estimate_all", &[("files", files), ("time", time)]);
        if !ctx.out.json_mode {
            ctx.out.note(&text);
        }
        let question = ctx.t.t("index.confirm_all");
        ctx.require_confirmation("index repair --all", &question)?;
    }
    let data = ctx
        .api()
        .await?
        .post("/admin/reindex", Some(json!({"scope": scope})))
        .await?;
    ctx.out.result(&data, |out: &mut Output, doc: &Value| {
        let id = display_str(doc.get("repair_id"));
        let key = if truthy(doc.get("created")) {
            "index.repair_queued"
        } else {
            "index.repair_running"
        };
        let text = out.t.t_with(key, &[("id", id)]);
        out.line(&text);
    });
    Ok(0)
}

/// `bento index cancel`: remove the queued work of the repair in progress.
pub async fn index_cancel(ctx: &mut Context) -> Result<i32, CliError> {
    let api = ctx.api().await?;
    let summary = api.get("/work/summary", None).await?;
    let Some(repair_id) = summary
        .get("repair")
        .and_then(|repair| repair.get("id"))
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        let data = json!({"repair_id": null, "cancelled_jobs": 0});
        ctx.out.result(&data, |out: &mut Output, _doc: &Value| {
            let text = out.t.t("index.no_repair");
            out.line(&text);
        });
        return Ok(0);
    };
    let cancelled = api.post(&format!("/admin/reindex/{repair_id}/cancel"), None).await?;
    let data =
        json!({"repair_id": repair_id, "cancelled_jobs": cancelled.get("cancelled_jobs").cloned().unwrap_or(json!(0))});
    ctx.out.result(&data, |out: &mut Output, doc: &Value| {
        let count = display_str(doc.get("cancelled_jobs"));
        let text = out.t.t_with("index.cancelled", &[("count", count)]);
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
        group(
            &["index"],
            "Search index repairs",
            "Reparaciones del índice de búsqueda",
            None,
        ),
        runnable(
            &["index", "repair"],
            "Repair the search index (only what is missing; --all redoes everything)",
            "Repara el índice de búsqueda (solo lo que falta; --all rehace todo)",
            vec![arg(
                &["--all"],
                "Redo every file from scratch (shows the estimate and asks first)",
                "Rehace todos los archivos desde cero (muestra el estimado y pregunta antes)",
                ArgOptions {
                    action: Some("store_true"),
                    ..Default::default()
                },
            )],
            "Repair",
        ),
        runnable(
            &["index", "cancel"],
            "Cancel the search index repair in progress",
            "Cancela la reparación del índice en curso",
            vec![],
            "RepairCancel",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rough_durations_read_like_the_app() {
        assert_eq!(rough_duration(0), "<1 min");
        assert_eq!(rough_duration(59), "<1 min");
        assert_eq!(rough_duration(60), "~1 min");
        assert_eq!(rough_duration(61), "~2 min");
        assert_eq!(rough_duration(3600), "~1 h");
        assert_eq!(rough_duration(4200), "~1 h 10 min");
    }

    #[test]
    fn index_commands_are_in_the_catalog() {
        let paths: Vec<Vec<&str>> = commands().into_iter().map(|command| command.path).collect();
        assert!(paths.contains(&vec!["index", "repair"]));
        assert!(paths.contains(&vec!["index", "cancel"]));
    }

    #[test]
    fn error_column_is_cut_by_characters() {
        let text = "é".repeat(80);
        assert_eq!(first_chars(&text, 60).chars().count(), 60);
        assert_eq!(first_chars("short", 60), "short");
    }

    #[test]
    fn round_half_even_is_bankers_rounding() {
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

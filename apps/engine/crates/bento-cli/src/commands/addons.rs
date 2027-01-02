//! Optional runtime addons (OCR, faces, pets, llama-server): list, install (waits until ready), remove.

use std::time::{Duration, Instant};

use serde_json::{Map, Value};

use crate::catalog::{Arg, ArgOptions, Command, arg};
use crate::commands::common::{cell, list, map_of, obj, s, str_or, truthy};
use crate::context::Context;
use crate::errors::CliError;
use crate::i18n::display_str;
use crate::output::{Output, Progress, human_size};

pub const ADDON_IDS: [&str; 4] = ["ocr", "faces", "pets", "llama-server"];
/// Seconds between status polls (0 in tests).
pub const POLL_SECONDS: f64 = if cfg!(test) { 0.0 } else { 1.0 };
pub const DEFAULT_WAIT_SECONDS: f64 = 1800.0;
const BUSY: [&str; 2] = ["downloading", "verifying"];

fn is_busy(state: Option<&Value>) -> bool {
    state.and_then(Value::as_str).is_some_and(|state| BUSY.contains(&state))
}

fn state_label(out: &Output, state: Option<&Value>) -> String {
    let text = state.map_or_else(|| "None".to_owned(), display_str);
    let key = format!("addons.state.{text}");
    if out.t.has(&key) {
        out.t.t(&key)
    } else if state.is_some_and(truthy) {
        text
    } else {
        "-".to_owned()
    }
}

fn int_of(value: Option<&Value>) -> Option<i64> {
    value.filter(|value| !value.is_boolean()).and_then(Value::as_i64)
}

fn progress_text(out: &Output, item: &Value) -> String {
    let done = int_of(item.get("bytes_done")).unwrap_or(0);
    let total = int_of(item.get("bytes_total"));
    let Some(total) = total.filter(|total| *total > 0) else {
        return "-".to_owned();
    };
    if !is_busy(item.get("state")) {
        return "-".to_owned();
    }
    let ratio = (done as f64 / total as f64).min(1.0);
    let percent = (ratio * 100.0) as i64;
    format!(
        "{percent}% ({}/{})",
        human_size(Some(done), out.lang()),
        human_size(Some(total), out.lang())
    )
}

fn render_list(out: &mut Output, doc: &Value) {
    let items = list(doc, "items");
    let rows: Vec<Vec<String>> = items
        .iter()
        .map(|item| {
            vec![
                cell(item.get("id")),
                state_label(out, item.get("state")),
                str_or(item, "source", "-"),
                progress_text(out, item),
            ]
        })
        .collect();
    let headers = vec![
        out.t.t("col.id"),
        out.t.t("col.state"),
        out.t.t("col.source"),
        out.t.t("col.progress"),
    ];
    out.table(&headers, &rows, None);
    for item in &items {
        if item.get("state").and_then(Value::as_str) == Some("error") && item.get("error").is_some_and(truthy) {
            let id = item.get("id").map_or_else(|| "None".to_owned(), display_str);
            let error = item.get("error").map(display_str).unwrap_or_default();
            out.line(&format!("! {id}: {error}"));
        }
    }
}

pub async fn ls(ctx: &mut Context) -> Result<i32, CliError> {
    let data = ctx.api().await?.get("/addons", None).await?;
    let document = Value::Object(map_of(vec![("items", Value::Array(list(&data, "items")))]));
    ctx.out.result(&document, render_list);
    Ok(0)
}

async fn status(ctx: &mut Context, addon_id: &str) -> Result<Value, CliError> {
    let data = ctx.api().await?.get("/addons", None).await?;
    for item in list(&data, "items") {
        if item.is_object() && item.get("id").and_then(Value::as_str) == Some(addon_id) {
            return Ok(item);
        }
    }
    Err(CliError::new(
        "addon_not_found",
        &format!("Unknown addon: {addon_id}"),
        map_of(vec![("addon", s(addon_id))]),
        None,
    ))
}

fn failed(addon_id: &str, status: &Value) -> CliError {
    let state = status.get("state").cloned().unwrap_or(Value::Null);
    let error = match status.get("error").filter(|value| truthy(value)) {
        Some(error) => error.clone(),
        None => s(format!("state {}", state_label_raw(&state))),
    };
    CliError::new(
        "addon_install_failed",
        &format!("The {addon_id} addon could not be installed"),
        map_of(vec![
            ("addon", s(addon_id)),
            ("state", state),
            ("error", error),
            ("status", status.clone()),
        ]),
        None,
    )
}

fn state_label_raw(state: &Value) -> String {
    display_str(state)
}

/// Progress on stderr only: NDJSON `addon_progress` events with --json, a TTY bar for humans.
struct Reporter {
    addon_id: String,
    previous: Option<Value>,
    bar: Option<Progress>,
}

const KEYS: [&str; 3] = ["state", "bytes_done", "bytes_total"];

impl Reporter {
    fn new(addon_id: &str) -> Self {
        Self {
            addon_id: addon_id.to_owned(),
            previous: None,
            bar: None,
        }
    }

    fn field(value: &Value, key: &str) -> Value {
        value.get(key).cloned().unwrap_or(Value::Null)
    }

    fn update(&mut self, ctx: &mut Context, status: &Value) {
        let previous = self.previous.clone();
        if let Some(previous) = &previous {
            if KEYS
                .iter()
                .all(|key| Self::field(previous, key) == Self::field(status, key))
            {
                return;
            }
        }
        self.previous = Some(status.clone());
        let mut event = map_of(vec![("id", s(self.addon_id.clone()))]);
        for key in KEYS {
            event.insert(key.to_owned(), Self::field(status, key));
        }
        ctx.out.event("addon_progress", Value::Object(event));
        let state = status.get("state").and_then(Value::as_str);
        let previous_state = previous
            .as_ref()
            .and_then(|previous| previous.get("state"))
            .and_then(Value::as_str);
        if state == Some("verifying") && (previous.is_none() || previous_state != Some("verifying")) {
            self.close();
            let text = ctx.t.t_with("addons.verifying", &[("id", self.addon_id.clone())]);
            ctx.out.note(&text);
            return;
        }
        let total = int_of(status.get("bytes_total"));
        let done = int_of(status.get("bytes_done"));
        if state == Some("downloading") {
            if let Some(total) = total.filter(|total| *total > 0) {
                if self.bar.is_none() {
                    let label = ctx.t.t_with("addons.progress", &[("id", self.addon_id.clone())]);
                    self.bar = Some(ctx.out.progress(total, &label));
                }
                if let Some(bar) = &self.bar {
                    bar.set_total(total);
                    bar.set_done(done.unwrap_or(0));
                    bar.render(false);
                }
            }
        }
    }

    fn close(&mut self) {
        if let Some(bar) = self.bar.take() {
            bar.close();
        }
    }
}

pub async fn install(ctx: &mut Context) -> Result<i32, CliError> {
    let addon_id = ctx.flag_str("addon").unwrap_or_default();
    let mut status = Value::Object(obj(ctx
        .api()
        .await?
        .post(&format!("/addons/{addon_id}/install"), None)
        .await?));
    if status.get("state").and_then(Value::as_str) == Some("error") {
        return Err(failed(&addon_id, &status));
    }
    if ctx.flag_bool("no_wait") || status.get("state").and_then(Value::as_str) == Some("ready") {
        ctx.out.result(&status, render_install);
        return Ok(0);
    }
    let limit = ctx.flag_f64("timeout").filter(|limit| *limit != 0.0);
    let deadline = Instant::now() + Duration::from_secs_f64(limit.unwrap_or(DEFAULT_WAIT_SECONDS).max(0.0));
    let note = ctx.t.t_with("addons.installing", &[("id", addon_id.clone())]);
    ctx.out.note(&note);
    let mut reporter = Reporter::new(&addon_id);
    let outcome: Result<(), CliError> = async {
        loop {
            reporter.update(ctx, &status);
            let state = status.get("state").cloned().unwrap_or(Value::Null);
            if state.as_str() == Some("ready") {
                return Ok(());
            }
            let installed = status.get("installed").is_some_and(truthy);
            if state.as_str() == Some("error") || (!is_busy(Some(&state)) && !installed) {
                return Err(failed(&addon_id, &status));
            }
            if Instant::now() >= deadline {
                return Err(CliError::new(
                    "addon_install_timeout",
                    &format!("The {addon_id} addon was still installing when the wait ended"),
                    map_of(vec![
                        ("addon", s(addon_id.clone())),
                        ("state", state),
                        ("status", status.clone()),
                    ]),
                    None,
                ));
            }
            tokio::time::sleep(Duration::from_secs_f64(POLL_SECONDS)).await;
            status = self::status(ctx, &addon_id).await?;
        }
    }
    .await;
    reporter.close();
    outcome?;
    ctx.out.result(&status, render_install);
    Ok(0)
}

fn render_install(out: &mut Output, doc: &Value) {
    let id = doc.get("id").map_or_else(|| "None".to_owned(), display_str);
    let text = if doc.get("state").and_then(Value::as_str) == Some("ready") {
        out.t
            .t_with("addons.ready", &[("id", id), ("source", str_or(doc, "source", "-"))])
    } else {
        out.t.t_with(
            "addons.install_started",
            &[("id", id), ("state", state_label(out, doc.get("state")))],
        )
    };
    out.line(&text);
}

pub async fn remove(ctx: &mut Context) -> Result<i32, CliError> {
    let addon_id = ctx.flag_str("addon").unwrap_or_default();
    let question = ctx.t.t_with("addons.confirm_remove", &[("id", addon_id.clone())]);
    ctx.require_confirmation("addons remove", &question)?;
    let status = Value::Object(obj(ctx
        .api()
        .await?
        .delete(&format!("/addons/{addon_id}"), None)
        .await?));
    ctx.out.result(&status, render_removed);
    Ok(0)
}

fn render_removed(out: &mut Output, doc: &Value) {
    let id = doc.get("id").map_or_else(|| "None".to_owned(), display_str);
    let text = out.t.t_with(
        "addons.removed",
        &[("id", id), ("state", state_label(out, doc.get("state")))],
    );
    out.line(&text);
}

fn addon_arg() -> Arg {
    arg(
        &["addon"],
        "Addon id",
        "Id del complemento",
        ArgOptions {
            choices: Some(ADDON_IDS.to_vec()),
            ..Default::default()
        },
    )
}

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            path: vec!["addons"],
            summary_en: "Optional runtime addons (OCR, People faces and pets, llama-server for smart search)",
            summary_es: "Complementos opcionales (OCR, caras y mascotas de Personas, llama-server para la búsqueda inteligente)",
            runnable: false,
            args: vec![],
            output: "Object",
            hidden: false,
            default_child: Some("list"),
        },
        Command {
            path: vec!["addons", "list"],
            summary_en: "Show addon state, source and download progress",
            summary_es: "Muestra estado, origen y progreso de los complementos",
            runnable: true,
            args: vec![],
            output: "AddonList",
            hidden: false,
            default_child: None,
        },
        Command {
            path: vec!["addons", "install"],
            summary_en: "Download and install an addon; waits until ready (--timeout, default 1800 s)",
            summary_es: "Descarga e instala un complemento; espera a que esté listo (--timeout, 1800 s por defecto)",
            runnable: true,
            args: vec![
                addon_arg(),
                arg(
                    &["--no-wait"],
                    "Return right after starting the download",
                    "Vuelve en cuanto empieza la descarga",
                    ArgOptions {
                        action: Some("store_true"),
                        ..Default::default()
                    },
                ),
            ],
            output: "AddonStatus",
            hidden: false,
            default_child: None,
        },
        Command {
            path: vec!["addons", "remove"],
            summary_en: "Remove a downloaded addon (needs --yes off a TTY)",
            summary_es: "Quita un complemento descargado (requiere --yes fuera de una terminal)",
            runnable: true,
            args: vec![addon_arg()],
            output: "AddonStatus",
            hidden: false,
            default_child: None,
        },
    ]
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use serde_json::json;

    use super::*;
    use crate::app::testing::invoke;
    use crate::commands::test_support::{FakeApi, error_response};

    fn status(addon_id: &str, state: &str, extra: Value) -> Value {
        let mut base = json!({
            "id": addon_id,
            "installed": state == "ready",
            "state": state,
            "source": if state == "ready" { "downloaded" } else { "none" },
            "bytes_done": 0,
            "bytes_total": 0,
            "error": null,
        });
        if let (Some(base), Some(extra)) = (base.as_object_mut(), extra.as_object()) {
            for (key, value) in extra {
                base.insert(key.clone(), value.clone());
            }
        }
        base
    }

    fn listing(items: Vec<Value>) -> Value {
        json!({ "items": items })
    }

    #[tokio::test]
    async fn list_prints_items_as_json() {
        let api = FakeApi::start().await;
        let items = vec![
            status("ocr", "ready", json!({"source": "builtin"})),
            status("llama-server", "not_installed", json!({})),
        ];
        api.on("GET", "/addons", vec![listing(items.clone()).into()]);
        let result = api.cli(&["addons", "--json"], "").await;
        assert_eq!(result.code, 0, "{}", result.stderr);
        assert_eq!(result.json(), json!({ "items": items }));
        let human = api.cli(&["addons", "list"], "").await;
        assert_eq!(human.code, 0);
        assert!(human.stdout.contains("llama-server") && human.stdout.contains("not installed"));
    }

    #[tokio::test]
    async fn install_waits_until_ready_and_keeps_stdout_one_document() {
        let api = FakeApi::start().await;
        api.on(
            "POST",
            "/addons/ocr/install",
            vec![status("ocr", "downloading", json!({})).into()],
        );
        api.on(
            "GET",
            "/addons",
            vec![
                listing(vec![status(
                    "ocr",
                    "downloading",
                    json!({"bytes_done": 10, "bytes_total": 100}),
                )])
                .into(),
                listing(vec![status(
                    "ocr",
                    "verifying",
                    json!({"bytes_done": 100, "bytes_total": 100}),
                )])
                .into(),
                listing(vec![status(
                    "ocr",
                    "ready",
                    json!({"bytes_done": 100, "bytes_total": 100}),
                )])
                .into(),
            ],
        );
        let result = api.cli(&["addons", "install", "ocr", "--json"], "").await;
        assert_eq!(result.code, 0, "{}", result.stderr);
        assert_eq!(result.json()["state"], json!("ready"));
        assert_eq!(result.json()["id"], json!("ocr"));
        assert_eq!(api.calls("POST", "/addons/ocr/install").len(), 1);
        assert_eq!(api.calls("GET", "/addons").len(), 3);
        let events: Vec<Value> = result
            .stderr
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert!(events.iter().all(|event| event["event"] == json!("addon_progress")));
        let states: Vec<Value> = events.iter().map(|event| event["state"].clone()).collect();
        assert_eq!(
            states,
            vec![
                json!("downloading"),
                json!("downloading"),
                json!("verifying"),
                json!("ready")
            ]
        );
    }

    #[tokio::test]
    async fn install_error_exits_with_stable_code() {
        let api = FakeApi::start().await;
        api.on(
            "POST",
            "/addons/llama-server/install",
            vec![status("llama-server", "downloading", json!({})).into()],
        );
        api.on(
            "GET",
            "/addons",
            vec![
                listing(vec![status(
                    "llama-server",
                    "error",
                    json!({"error": "checksum missing for archive"}),
                )])
                .into(),
            ],
        );
        let result = api.cli(&["addons", "install", "llama-server", "--json"], "").await;
        assert_eq!(result.code, 1);
        assert_eq!(result.stdout, "");
        let error = result.error();
        assert_eq!(error["code"], json!("addon_install_failed"));
        assert_eq!(error["details"]["error"], json!("checksum missing for archive"));
        assert_eq!(error["details"]["addon"], json!("llama-server"));
    }

    #[tokio::test]
    async fn install_times_out() {
        let api = FakeApi::start().await;
        api.on(
            "POST",
            "/addons/ocr/install",
            vec![status("ocr", "downloading", json!({})).into()],
        );
        api.on(
            "GET",
            "/addons",
            vec![
                listing(vec![status(
                    "ocr",
                    "downloading",
                    json!({"bytes_done": 1, "bytes_total": 100}),
                )])
                .into(),
            ],
        );
        let result = api
            .cli(&["addons", "install", "ocr", "--timeout", "0.05", "--json"], "")
            .await;
        assert_eq!(result.code, 1);
        assert_eq!(result.error()["code"], json!("addon_install_timeout"));
    }

    #[tokio::test]
    async fn install_no_wait_returns_post_status() {
        let api = FakeApi::start().await;
        api.on(
            "POST",
            "/addons/ocr/install",
            vec![status("ocr", "downloading", json!({})).into()],
        );
        let result = api.cli(&["addons", "install", "ocr", "--no-wait", "--json"], "").await;
        assert_eq!(result.code, 0, "{}", result.stderr);
        assert_eq!(result.json()["state"], json!("downloading"));
        assert!(api.calls("GET", "/addons").is_empty());
    }

    #[tokio::test]
    async fn install_already_ready_does_not_poll() {
        let api = FakeApi::start().await;
        api.on(
            "POST",
            "/addons/ocr/install",
            vec![status("ocr", "ready", json!({"source": "builtin"})).into()],
        );
        let result = api.cli(&["addons", "install", "ocr", "--json"], "").await;
        assert_eq!(result.code, 0);
        assert_eq!(result.json()["source"], json!("builtin"));
        assert!(api.calls("GET", "/addons").is_empty());
    }

    #[tokio::test]
    async fn remove_needs_confirmation_then_deletes() {
        let api = FakeApi::start().await;
        api.on(
            "DELETE",
            "/addons/llama-server",
            vec![status("llama-server", "not_installed", json!({})).into()],
        );
        let refused = api.cli(&["addons", "remove", "llama-server", "--json"], "").await;
        assert_eq!(refused.code, 2);
        assert_eq!(refused.error()["code"], json!("confirmation_required"));
        assert!(api.calls("DELETE", "/addons/llama-server").is_empty());
        let result = api
            .cli(&["addons", "remove", "llama-server", "--yes", "--json"], "")
            .await;
        assert_eq!(result.code, 0, "{}", result.stderr);
        assert_eq!(result.json()["state"], json!("not_installed"));
        assert_eq!(api.calls("DELETE", "/addons/llama-server").len(), 1);
    }

    #[tokio::test]
    async fn unknown_addon_is_a_usage_error() {
        let api = FakeApi::start().await;
        let result = api.cli(&["addons", "install", "ffmpeg", "--json"], "").await;
        assert_eq!(result.code, 2);
        assert_eq!(result.error()["code"], json!("usage_error"));
        assert!(api.requests().is_empty());
    }

    #[tokio::test]
    async fn backend_not_found_maps_to_exit_3() {
        let api = FakeApi::start().await;
        api.on(
            "DELETE",
            "/addons/ocr",
            vec![error_response(404, "addon_not_found", json!({}))],
        );
        let result = api.cli(&["addons", "remove", "ocr", "--yes", "--json"], "").await;
        assert_eq!(result.code, 3);
        assert_eq!(result.error()["code"], json!("addon_not_found"));
    }

    #[tokio::test]
    async fn addons_are_in_the_catalog() {
        let api = FakeApi::start().await;
        let document = api.cli(&["commands", "--json"], "").await.json();
        let commands = document["commands"].as_array().cloned().unwrap_or_default();
        let by_name: HashMap<String, Value> = commands
            .into_iter()
            .map(|command| (command["name"].as_str().unwrap_or("").to_owned(), command))
            .collect();
        assert_eq!(by_name["addons"]["default_subcommand"], json!("list"));
        let install: HashMap<String, Value> = by_name["addons install"]["args"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|arg| (arg["name"].as_str().unwrap_or("").to_owned(), arg))
            .collect();
        assert_eq!(
            install["addon"]["choices"],
            json!(["ocr", "faces", "pets", "llama-server"])
        );
        assert!(install.contains_key("--no-wait"));
    }
}

//! Upload, download, cat.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::catalog::{ArgOptions, Command, arg};
use crate::commands::common::{resolve, truthy};
use crate::commands::space_scope::{chosen_space_id, note_destination, space_param};
use crate::context::Context;
use crate::errors::{CliError, EXIT_PARTIAL, EXIT_UNREACHABLE, usage};
use crate::local_files::{WalkOptions, safe_local_name};
use crate::output::{Output, Progress, human_size};
use crate::transfer::{Downloader, UploadOptions, Uploader, planned_bytes, summarize};

pub const WAIT_POLL_SECONDS: f64 = 2.0;
/// `--wait` without `--timeout`: give up after an hour.
const WAIT_DEFAULT_SECONDS: f64 = 3600.0;

/// Display text of a value; a missing key reads as `None`.
fn display_str(value: Option<&Value>) -> String {
    value.map_or_else(|| "None".to_string(), crate::i18n::display_str)
}

fn int_of(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::Number(number)) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|n| n as i64))
            .unwrap_or(0),
        _ => 0,
    }
}

fn count_text(value: Option<&Value>) -> String {
    value
        .map(|value| display_str(Some(value)))
        .unwrap_or_else(|| "0".to_string())
}

fn details(pairs: &[(&str, Value)]) -> Map<String, Value> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.clone()))
        .collect()
}

/// `Path(text).expanduser()`.
pub fn expand_user(text: &str) -> PathBuf {
    if text == "~" {
        return dirs::home_dir().unwrap_or_else(|| PathBuf::from(text));
    }
    if let Some(rest) = text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\"))
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest);
    }
    PathBuf::from(text)
}

/// `Path.resolve()` (non-strict): canonical when it exists, otherwise absolute.
fn resolved_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_path_buf())
}

pub async fn upload(ctx: &mut Context) -> Result<i32, CliError> {
    let t = ctx.t;
    let jobs = ctx.flag_i64("jobs").unwrap_or(2);
    if !(1..=16).contains(&jobs) {
        return Err(usage("--jobs must be between 1 and 16", Map::new()));
    }
    let local = ctx.flag_list("local");
    let to = ctx
        .flag_str("to")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "/".to_string());
    let dry_run = ctx.flag_bool("dry_run");
    let wait = ctx.flag_bool("wait");
    let options = UploadOptions {
        to: to.clone(),
        walk: WalkOptions {
            include: ctx.flag_list("include"),
            exclude: ctx.flag_list("exclude"),
            hidden: ctx.flag_bool("hidden"),
            follow_symlinks: ctx.flag_bool("follow_symlinks"),
            flatten: ctx.flag_bool("flatten"),
        },
        jobs,
        dry_run,
        dedupe: !ctx.flag_bool("no_dedupe"),
        space_id: chosen_space_id(ctx).await?,
    };
    note_destination(ctx).await?;
    // The progress bar exists only once the folders are ready; bytes reported before that are dropped.
    let progress: Arc<Mutex<Option<Progress>>> = Arc::new(Mutex::new(None));
    let hook = Arc::clone(&progress);
    let on_bytes: Arc<dyn Fn(i64) + Send + Sync> = Arc::new(move |amount: i64| {
        if let Ok(guard) = hook.lock()
            && let Some(bar) = guard.as_ref()
        {
            bar.advance(amount);
        }
    });
    let api = ctx.api().await?;
    let mut uploader = Uploader::new(api, options, Some(on_bytes));
    ctx.out.note(&t.t("upload.scanning"));
    let mut entries = uploader.plan(&local);
    uploader.hash_all(&mut entries).await;
    uploader.lookup(&mut entries).await?;
    if !dry_run {
        uploader.ensure_folders(&mut entries).await?;
        let bar = ctx.out.progress(planned_bytes(&entries), &t.t("upload.progress"));
        if let Ok(mut guard) = progress.lock() {
            *guard = Some(bar.clone());
        }
        uploader.upload_all(&mut entries).await?;
        bar.close();
    }
    let mut document = match summarize(&entries, &to, dry_run) {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    if wait && !dry_run && document.get("uploaded").is_some_and(truthy) {
        let remote = wait_remote(ctx).await?;
        document.insert("remote".into(), remote);
    }
    let failed = document.get("failed").is_some_and(truthy);
    ctx.out.result(&Value::Object(document), render_upload);
    Ok(if failed { EXIT_PARTIAL } else { 0 })
}

/// `--wait`: until `activity.uploads` is idle (the worker encrypts and sends to Telegram).
async fn wait_remote(ctx: &mut Context) -> Result<Value, CliError> {
    let limit = ctx
        .flag_f64("timeout")
        .filter(|value| *value != 0.0)
        .unwrap_or(WAIT_DEFAULT_SECONDS);
    let deadline = Instant::now() + Duration::from_secs_f64(limit.max(0.0));
    let note = ctx.t.t("upload.waiting_remote");
    ctx.out.note(&note);
    let params = json!({"space": space_param(ctx).await?});
    let api = ctx.api().await?;
    loop {
        let activity = api.get("/activity", Some(params.clone())).await?;
        let uploads = match activity.get("uploads") {
            Some(Value::Object(map)) if !map.is_empty() => Value::Object(map.clone()),
            _ => json!({}),
        };
        let summary = activity.get("summary").cloned().unwrap_or(Value::Null);
        if !uploads.get("active").is_some_and(truthy) && !uploads.get("queued").is_some_and(truthy) {
            return Ok(json!({"idle": true, "summary": summary}));
        }
        if Instant::now() >= deadline {
            return Ok(json!({"idle": false, "summary": summary, "uploads": uploads}));
        }
        tokio::time::sleep(Duration::from_secs_f64(WAIT_POLL_SECONDS)).await;
    }
}

fn render_upload(out: &mut Output, data: &Value) {
    let t = out.t;
    for item in data.get("items").and_then(Value::as_array).cloned().unwrap_or_default() {
        let status = item.get("status").and_then(Value::as_str).unwrap_or("");
        let local = display_str(item.get("local_path"));
        match status {
            "failed" => {
                let error = item.get("error").cloned().unwrap_or(json!({}));
                let message = t.error_message(
                    error.get("code").and_then(Value::as_str).unwrap_or(""),
                    error.get("message").and_then(Value::as_str).unwrap_or(""),
                    &error
                        .get("details")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default(),
                );
                out.line(&format!("✗ {local}: {message}"));
            }
            "duplicate" if !out.quiet => {
                let path = match item.get("path") {
                    Some(path) if truthy(path) => display_str(Some(path)),
                    _ => "?".to_string(),
                };
                out.line(&t.t_with("upload.duplicate", &[("local", local), ("path", path)]));
            }
            "uploaded" if !out.quiet => out.line(&format!("✓ {local} → {}", display_str(item.get("path")))),
            "planned" => out.line(&t.t_with("upload.planned", &[("local", local)])),
            _ => {}
        }
    }
    if data.get("dry_run").is_some_and(truthy) {
        let size = human_size(Some(int_of(data.get("planned_bytes"))), out.lang());
        out.line(&t.t_with(
            "upload.dry_run_summary",
            &[
                ("planned", count_text(data.get("planned"))),
                ("duplicates", display_str(data.get("duplicates"))),
                ("skipped", display_str(data.get("skipped"))),
                ("size", size),
            ],
        ));
    } else {
        let size = human_size(Some(int_of(data.get("bytes"))), out.lang());
        out.line(&t.t_with(
            "upload.summary",
            &[
                ("uploaded", display_str(data.get("uploaded"))),
                ("duplicates", display_str(data.get("duplicates"))),
                ("skipped", display_str(data.get("skipped"))),
                ("failed", display_str(data.get("failed"))),
                ("size", size),
            ],
        ));
        if data.get("uploaded").is_some_and(truthy) {
            out.note(&t.t("upload.remote_hint"));
        }
    }
}

pub async fn download(ctx: &mut Context) -> Result<i32, CliError> {
    let t = ctx.t;
    let to = ctx
        .flag_str("to")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| ".".to_string());
    let directory = expand_user(&to);
    let recursive = ctx.flag_bool("recursive");
    let overwrite = ctx.flag_bool("overwrite");
    let inputs = ctx.flag_list("paths");
    if directory.exists() && !directory.is_dir() {
        return Err(usage(
            "--to must be a directory",
            details(&[("to", json!(directory.to_string_lossy()))]),
        ));
    }
    let mut resolved_items: Vec<Map<String, Value>> = Vec::new();
    for value in &inputs {
        resolved_items.push(resolve(ctx, value).await?);
    }
    for resolved in &resolved_items {
        let kind = resolved.get("kind").and_then(Value::as_str);
        if matches!(kind, Some("folder") | Some("root")) && !recursive {
            return Err(usage(
                "This is a folder: use download -r",
                details(&[("path", resolved.get("path").cloned().unwrap_or(Value::Null))]),
            ));
        }
    }
    let total: i64 = resolved_items
        .iter()
        .map(|item| int_of(item.get("asset").and_then(|asset| asset.get("size_bytes"))))
        .sum();
    let progress = ctx.out.progress(total, &t.t("download.progress"));
    let bar = progress.clone();
    let on_bytes: Arc<dyn Fn(i64) + Send + Sync> = Arc::new(move |amount: i64| bar.advance(amount));
    let api = ctx.api().await?;
    let mut downloader = Downloader::new(api, overwrite, Some(on_bytes));
    downloader.space_id = chosen_space_id(ctx).await?;
    for resolved in &resolved_items {
        let kind = resolved.get("kind").and_then(Value::as_str);
        let path = match resolved.get("path") {
            Some(path) if truthy(path) => display_str(Some(path)),
            _ => "/".to_string(),
        };
        match kind {
            Some("asset") => {
                let asset = resolved.get("asset").cloned().unwrap_or(Value::Null);
                downloader.file(&asset, &path, &directory).await;
            }
            Some("folder") => {
                let folder = resolved.get("folder").cloned().unwrap_or(Value::Null);
                let folder_id = display_str(folder.get("id"));
                let name = match folder.get("name") {
                    Some(name) if truthy(name) => display_str(Some(name)),
                    _ => folder_id.clone(),
                };
                let target = directory.join(safe_local_name(&name, "archivo"));
                downloader.folder(Some(&folder_id), &path, &target).await?;
            }
            _ => downloader.folder(None, "/", &directory).await?,
        }
    }
    progress.close();
    let mut document = match downloader.summary() {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    document.insert("to".into(), json!(resolved_path(&directory).to_string_lossy()));
    let failed = document.get("failed").is_some_and(truthy);
    ctx.out.result(&Value::Object(document), render_download);
    Ok(if failed { EXIT_PARTIAL } else { 0 })
}

fn render_download(out: &mut Output, data: &Value) {
    let t = out.t;
    for item in data.get("items").and_then(Value::as_array).cloned().unwrap_or_default() {
        match item.get("status").and_then(Value::as_str) {
            Some("failed") => {
                let message = item
                    .get("error")
                    .and_then(|error| error.get("message"))
                    .map(|m| display_str(Some(m)))
                    .unwrap_or_default();
                out.line(&format!("✗ {}: {message}", display_str(item.get("path"))));
            }
            Some("skipped") => {
                out.line(&t.t_with("download.exists", &[("local", display_str(item.get("local_path")))]))
            }
            _ if !out.quiet => out.line(&format!(
                "✓ {} → {}",
                display_str(item.get("path")),
                display_str(item.get("local_path"))
            )),
            _ => {}
        }
    }
    let size = human_size(Some(int_of(data.get("bytes"))), out.lang());
    out.line(&t.t_with(
        "download.summary",
        &[
            ("downloaded", display_str(data.get("downloaded"))),
            ("skipped", display_str(data.get("skipped"))),
            ("failed", display_str(data.get("failed"))),
            ("size", size),
        ],
    ));
    if data.get("skipped").is_some_and(truthy) {
        out.note(&t.t("download.overwrite_hint"));
    }
}

pub async fn cat(ctx: &mut Context) -> Result<i32, CliError> {
    let value = ctx.flag_str("path").unwrap_or_default();
    let resolved = resolve(ctx, &value).await?;
    if resolved.get("kind").and_then(Value::as_str) != Some("asset") {
        return Err(CliError::new(
            "not_a_file",
            "cat needs a file",
            details(&[("path", resolved.get("path").cloned().unwrap_or(Value::Null))]),
            Some(2),
        ));
    }
    let asset_id = display_str(resolved.get("asset").and_then(|asset| asset.get("id")));
    let api = ctx.api().await?;
    let mut response = api.stream("GET", &format!("/assets/{asset_id}/content"), None).await?;
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => ctx.out.write_stdout_bytes(&chunk),
            Ok(None) => break,
            Err(_) => {
                return Err(CliError::new(
                    "bento_unreachable",
                    "Bento is not reachable",
                    details(&[("url", json!(api.base_url)), ("reason", json!("ReadError"))]),
                    Some(EXIT_UNREACHABLE),
                ));
            }
        }
        if ctx.out.broken_pipe {
            break;
        }
    }
    Ok(0)
}

pub fn commands() -> Vec<Command> {
    let flag = |flags: &[&'static str], en: &'static str, es: &'static str| {
        arg(
            flags,
            en,
            es,
            ArgOptions {
                action: Some("store_true"),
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
        command(
            &["upload"],
            "Upload files and directory trees (dedupe by content; resumable)",
            "Sube archivos y carpetas completas (sin duplicados; reanudable)",
            vec![
                arg(
                    &["local"],
                    "Local files or directories (DIR/ uploads only its contents)",
                    "Archivos o carpetas locales (DIR/ sube solo su contenido)",
                    ArgOptions {
                        nargs: Some("+"),
                        metavar: Some("LOCAL"),
                        ..Default::default()
                    },
                ),
                arg(
                    &["--to"],
                    "Destination Bento folder (created like mkdir -p; default /)",
                    "Carpeta de destino en Bento (se crea como mkdir -p; por defecto /)",
                    ArgOptions {
                        metavar: Some("PATH"),
                        ..Default::default()
                    },
                ),
                arg(
                    &["--exclude"],
                    "Skip names/relative paths matching GLOB (repeatable)",
                    "Omite nombres/rutas que coincidan con GLOB (repetible)",
                    ArgOptions {
                        action: Some("append"),
                        metavar: Some("GLOB"),
                        ..Default::default()
                    },
                ),
                arg(
                    &["--include"],
                    "Only upload files matching GLOB (repeatable)",
                    "Solo sube archivos que coincidan con GLOB (repetible)",
                    ArgOptions {
                        action: Some("append"),
                        metavar: Some("GLOB"),
                        ..Default::default()
                    },
                ),
                flag(
                    &["--hidden"],
                    "Include hidden files and OS junk",
                    "Incluye archivos ocultos y basura del sistema",
                ),
                flag(
                    &["--follow-symlinks"],
                    "Follow symbolic links while walking",
                    "Sigue enlaces simbólicos",
                ),
                flag(
                    &["--flatten"],
                    "Put every file directly in --to",
                    "Pone todos los archivos directamente en --to",
                ),
                arg(
                    &["--jobs"],
                    "Concurrent uploads (default 2)",
                    "Subidas simultáneas (por defecto 2)",
                    ArgOptions {
                        type_: Some("int"),
                        default: Some(json!(2)),
                        ..Default::default()
                    },
                ),
                flag(
                    &["--dry-run"],
                    "Plan only: hash and check duplicates, change nothing",
                    "Solo planifica: calcula hashes y duplicados, sin cambios",
                ),
                flag(
                    &["--no-dedupe"],
                    "Skip the duplicate pre-check (the API still deduplicates)",
                    "Omite la comprobación previa de duplicados",
                ),
                flag(
                    &["--wait"],
                    "Wait until the encrypted copies reach Telegram",
                    "Espera a que las copias cifradas lleguen a Telegram",
                ),
            ],
            "UploadSummary",
        ),
        command(
            &["download"],
            "Download files (or folders with -r); never overwrites without --overwrite",
            "Descarga archivos (o carpetas con -r); nunca sobrescribe sin --overwrite",
            vec![
                arg(
                    &["paths"],
                    "Bento paths or id:",
                    "Rutas de Bento o id:",
                    ArgOptions {
                        nargs: Some("+"),
                        metavar: Some("PATH"),
                        ..Default::default()
                    },
                ),
                arg(
                    &["--to"],
                    "Local directory (default: current)",
                    "Carpeta local (por defecto: la actual)",
                    ArgOptions {
                        metavar: Some("DIR"),
                        ..Default::default()
                    },
                ),
                flag(
                    &["-r", "--recursive"],
                    "Download folders recreating the tree",
                    "Descarga carpetas recreando el árbol",
                ),
                flag(
                    &["--overwrite"],
                    "Replace existing local files",
                    "Reemplaza archivos locales existentes",
                ),
            ],
            "DownloadSummary",
        ),
        command(
            &["cat"],
            "Write one file's content to stdout",
            "Escribe el contenido de un archivo en stdout",
            vec![arg(
                &["path"],
                "Bento path or id:",
                "Ruta de Bento o id:",
                ArgOptions::default(),
            )],
            "bytes",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_user_handles_the_home_prefix() {
        if let Some(home) = dirs::home_dir() {
            assert_eq!(expand_user("~"), home);
            assert_eq!(expand_user("~/Descargas"), home.join("Descargas"));
        }
        assert_eq!(expand_user("./out"), PathBuf::from("./out"));
        assert_eq!(expand_user("~otro/x"), PathBuf::from("~otro/x"));
    }

    #[test]
    fn resolved_path_is_absolute_even_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nueva");
        assert!(resolved_path(&missing).is_absolute());
        assert_eq!(resolved_path(dir.path()), std::fs::canonicalize(dir.path()).unwrap());
    }

    #[test]
    fn upload_flags_keep_their_dests() {
        let all = commands();
        let upload = all.iter().find(|command| command.path == vec!["upload"]).unwrap();
        let flags: Vec<&str> = upload.args.iter().map(|item| *item.flags.last().unwrap()).collect();
        for expected in ["--follow-symlinks", "--dry-run", "--no-dedupe", "--wait", "--jobs"] {
            assert!(flags.contains(&expected), "{expected}");
        }
        let download = all.iter().find(|command| command.path == vec!["download"]).unwrap();
        assert_eq!(download.args[2].flags, vec!["-r", "--recursive"]);
    }
}

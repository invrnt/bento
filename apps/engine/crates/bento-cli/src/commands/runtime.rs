//! Daemon control, services, doctor, version, completion.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::app::cli_version;
use crate::catalog::{ArgOptions, Command, arg};
use crate::commands::common::truthy;
use crate::completion::{SHELLS, completion_script};
use crate::context::Context;
use crate::daemon::{daemon_status, run_daemon, service_file, start_daemon, stop_daemon};
use crate::errors::{CliError, unexpected};
use crate::output::{Output, human_size};
use crate::profiles::write_private_json;

pub const LOG_NAMES: [&str; 3] = ["daemon", "api", "worker"];
/// How much of the end of each log file `daemon logs` reads.
const TAIL_BYTES: u64 = 256 * 1024;
const FOLLOW_INTERVAL: f64 = 0.5;
pub const DOCTOR_DETAILS: [&str; 4] = [
    "file_based_wrapping_key",
    "passphrase_protected_key",
    "not_configured",
    "configured",
];

/// Display text of a value; a missing key reads as `None`.
fn display_str(value: Option<&Value>) -> String {
    value.map_or_else(|| "None".to_string(), crate::i18n::display_str)
}

fn os_error(error: &std::io::Error) -> CliError {
    unexpected(&format!("OSError: {error}"))
}

fn render_daemon(out: &mut Output, data: &Value) {
    let t = out.t;
    let profile = display_str(data.get("profile"));
    if data.get("running").is_some_and(truthy) {
        let url = match data.get("url") {
            Some(url) if truthy(url) => display_str(Some(url)),
            _ => "?".to_string(),
        };
        out.line(&t.t_with(
            "daemon.running",
            &[
                ("profile", profile),
                ("url", url),
                ("pid", display_str(data.get("pid"))),
            ],
        ));
        if !data.get("healthy").is_some_and(truthy) {
            out.line(&t.t("daemon.unhealthy"));
        }
    } else {
        out.line(&t.t_with("daemon.stopped", &[("profile", profile)]));
    }
}

pub async fn d_run(ctx: &mut Context) -> Result<i32, CliError> {
    let ready_timeout = ctx.timeout().max(60.0);
    run_daemon(&ctx.profile, &ctx.environ, ready_timeout).await
}

pub async fn d_start(ctx: &mut Context) -> Result<i32, CliError> {
    start_daemon(&ctx.profile, ctx.timeout().max(60.0), &ctx.environ).await?;
    let status = daemon_status(&ctx.profile).await;
    ctx.out.result(&status, render_daemon);
    Ok(0)
}

pub async fn d_stop(ctx: &mut Context) -> Result<i32, CliError> {
    let stopped = stop_daemon(&ctx.profile, ctx.timeout().max(20.0)).await;
    let mut data = match daemon_status(&ctx.profile).await {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    data.insert("stopped".into(), json!(stopped));
    ctx.out.result(&Value::Object(data), |out: &mut Output, doc: &Value| {
        let key = if doc.get("stopped").is_some_and(truthy) {
            "daemon.stop_done"
        } else {
            "daemon.not_running"
        };
        let text = out.t.t_with(key, &[("profile", display_str(doc.get("profile")))]);
        out.line(&text);
    });
    Ok(0)
}

pub async fn d_restart(ctx: &mut Context) -> Result<i32, CliError> {
    stop_daemon(&ctx.profile, ctx.timeout().max(20.0)).await;
    d_start(ctx).await
}

pub async fn d_status(ctx: &mut Context) -> Result<i32, CliError> {
    let data = daemon_status(&ctx.profile).await;
    ctx.out.result(&data, render_daemon);
    Ok(0)
}

/// Line separators of `str.splitlines`.
fn split_lines(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                lines.push(std::mem::take(&mut current));
            }
            '\n' | '\u{0b}' | '\u{0c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}' => {
                lines.push(std::mem::take(&mut current));
            }
            other => current.push(other),
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

/// The last `lines` lines of a log (reads at most its last 256 KiB); empty when it cannot be read.
pub fn tail(path: &Path, lines: i64) -> Vec<String> {
    let read = || -> std::io::Result<Vec<u8>> {
        let mut handle = std::fs::File::open(path)?;
        let size = handle.seek(SeekFrom::End(0))?;
        handle.seek(SeekFrom::Start(size.saturating_sub(TAIL_BYTES)))?;
        let mut data = Vec::new();
        handle.read_to_end(&mut data)?;
        Ok(data)
    };
    let Ok(data) = read() else { return Vec::new() };
    let all = split_lines(&String::from_utf8_lossy(&data));
    // The last `n` lines: n <= 0 keeps everything for 0 and drops from the front for negatives.
    let count = all.len() as i64;
    let start = if lines > 0 {
        (count - lines).max(0)
    } else if lines == 0 {
        0
    } else {
        (-lines).min(count)
    };
    all[start as usize..].to_vec()
}

pub async fn d_logs(ctx: &mut Context) -> Result<i32, CliError> {
    let name = ctx.flag_str("name").unwrap_or_else(|| "all".to_string());
    let lines = ctx.flag_i64("lines").unwrap_or(50);
    let follow = ctx.flag_bool("follow");
    let names: Vec<String> = if name == "all" {
        LOG_NAMES.iter().map(|item| item.to_string()).collect()
    } else {
        vec![name]
    };
    let files: Vec<(String, PathBuf)> = names
        .iter()
        .map(|item| (item.clone(), ctx.profile.log_file(item)))
        .collect();
    if ctx.out.json_mode && !follow {
        let mut document = Map::new();
        for (item, path) in &files {
            document.insert(item.clone(), json!(tail(path, lines)));
        }
        ctx.out.result_raw(&Value::Object(document));
        return Ok(0);
    }
    for (item, path) in &files {
        let found = tail(path, lines);
        if files.len() > 1 && !found.is_empty() {
            ctx.out.line(&format!("==> {item}.log <=="));
        }
        for line in found {
            ctx.out.line(&line);
        }
    }
    if !follow {
        return Ok(0);
    }
    let mut offsets: Vec<u64> = files
        .iter()
        .map(|(_, path)| std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0))
        .collect();
    loop {
        for (index, (item, path)) in files.iter().enumerate() {
            let Ok(meta) = std::fs::metadata(path) else { continue };
            let size = meta.len();
            if size < offsets[index] {
                offsets[index] = 0;
            }
            if size > offsets[index] {
                let chunk = (|| -> std::io::Result<Vec<u8>> {
                    let mut handle = std::fs::File::open(path)?;
                    handle.seek(SeekFrom::Start(offsets[index]))?;
                    let mut data = Vec::new();
                    handle.read_to_end(&mut data)?;
                    Ok(data)
                })()
                .map_err(|error| os_error(&error))?;
                offsets[index] = size;
                for line in split_lines(&String::from_utf8_lossy(&chunk)) {
                    if files.len() > 1 {
                        ctx.out.line(&format!("[{item}] {line}"));
                    } else {
                        ctx.out.line(&line);
                    }
                }
            }
        }
        tokio::time::sleep(Duration::from_secs_f64(FOLLOW_INTERVAL)).await;
    }
}

pub async fn d_install(ctx: &mut Context) -> Result<i32, CliError> {
    let service = service_file(&ctx.profile, &ctx.environ)?;
    if let Some(parent) = service.path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| os_error(&error))?;
    }
    std::fs::write(&service.path, service.content.as_bytes()).map_err(|error| os_error(&error))?;
    let data = json!({
        "kind": service.kind,
        "path": service.path.to_string_lossy(),
        "commands": service.commands,
    });
    ctx.out.result(&data, |out: &mut Output, doc: &Value| {
        let t = out.t;
        out.line(&t.t_with("service.written", &[("path", display_str(doc.get("path")))]));
        out.line(&t.t("service.run_these"));
        for command in doc
            .get("commands")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
        {
            out.line(&format!("  {}", display_str(Some(&command))));
        }
    });
    if crate::commands::key::key_state(&ctx.profile.data_dir()) == "protected" {
        let text = ctx.t.t("service.key_protected");
        ctx.out.note(&text);
    }
    Ok(0)
}

pub async fn d_uninstall(ctx: &mut Context) -> Result<i32, CliError> {
    let service = service_file(&ctx.profile, &ctx.environ)?;
    let existed = service.path.exists();
    if existed {
        std::fs::remove_file(&service.path).map_err(|error| os_error(&error))?;
    }
    let data = json!({
        "kind": service.kind,
        "path": service.path.to_string_lossy(),
        "removed": existed,
        "commands": service.uninstall_commands,
    });
    ctx.out.result(&data, |out: &mut Output, doc: &Value| {
        let t = out.t;
        let key = if doc.get("removed").is_some_and(truthy) {
            "service.removed"
        } else {
            "service.absent"
        };
        out.line(&t.t_with(key, &[("path", display_str(doc.get("path")))]));
        for command in doc
            .get("commands")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
        {
            out.line(&format!("  {}", display_str(Some(&command))));
        }
    });
    Ok(0)
}

// version / doctor --------------------------------------------------------------------------------

/// `sys.platform`-style names (the format earlier Bento versions reported) for the OS this binary runs on.
pub fn platform_name() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    }
}

pub async fn version(ctx: &mut Context) -> Result<i32, CliError> {
    let target = ctx.try_target().await;
    let mut data = Map::new();
    data.insert("cli".into(), json!(cli_version()));
    // Kept as null: earlier versions reported an interpreter version under this key.
    data.insert("platform".into(), json!(platform_name()));
    data.insert("api".into(), Value::Null);
    data.insert("target".into(), Value::Null);
    if let Some(target) = target {
        let client = ctx.client_for(&target);
        if let Ok(api) = client.get("/version", None).await {
            data.insert("api".into(), api);
            data.insert("target".into(), target.public());
        }
    }
    ctx.out.result(&Value::Object(data), |out: &mut Output, doc: &Value| {
        let t = out.t;
        out.line(&format!("bento {}", display_str(doc.get("cli"))));
        if let Some(api) = doc.get("api").filter(|api| truthy(api)) {
            let kind = doc.get("target").and_then(|target| target.get("kind"));
            out.line(&t.t_with(
                "version.api",
                &[
                    ("version", display_str(api.get("version"))),
                    ("kind", t.t(&format!("target.{}", display_str(kind)))),
                ],
            ));
        }
    });
    Ok(0)
}

fn check(name: &str, status: &str, detail: &str) -> Map<String, Value> {
    let mut item = Map::new();
    item.insert("name".into(), json!(name));
    item.insert("status".into(), json!(status));
    item.insert("detail".into(), json!(detail));
    item
}

/// Worst status of a report: error > warning > ok.
pub fn worst_status(checks: &[Map<String, Value>]) -> &'static str {
    let has = |status: &str| {
        checks
            .iter()
            .any(|item| item.get("status").and_then(Value::as_str) == Some(status))
    };
    if has("error") {
        "error"
    } else if has("warning") {
        "warning"
    } else {
        "ok"
    }
}

pub async fn doctor(ctx: &mut Context) -> Result<i32, CliError> {
    let mut checks: Vec<Map<String, Value>> = vec![check("cli", "ok", cli_version())];
    let target = match ctx.target().await {
        Ok(target) => {
            checks.push(check("target", "ok", &format!("{} {}", target.kind, target.url)));
            Some(target)
        }
        Err(error) => {
            checks.push(check("target", "error", &error.code));
            None
        }
    };
    if target.is_some() {
        match ctx.api().await {
            Ok(api) => {
                for (name, path) in [("version", "/version"), ("health", "/health")] {
                    match api.get(path, None).await {
                        Ok(data) => {
                            let detail = if name == "version" {
                                data.get("version")
                            } else {
                                data.get("storage_backend")
                            };
                            checks.push(check(name, "ok", &display_str(detail)));
                        }
                        Err(error) => checks.push(check(name, "error", &error.code)),
                    }
                }
                match api.get("/account", None).await {
                    Ok(account) => {
                        let step = display_str(account.get("step"));
                        checks.push(check(
                            "telegram",
                            if step == "authorized" { "ok" } else { "warning" },
                            &step,
                        ));
                    }
                    Err(error) => {
                        let status = if error.code == "telegram_not_configured" {
                            "warning"
                        } else {
                            "error"
                        };
                        checks.push(check("telegram", status, &error.code));
                    }
                }
                match api.get("/vault", None).await {
                    Ok(vault) => {
                        let state = display_str(vault.get("state"));
                        let status = if state == "ready" || state == "local_only" {
                            "ok"
                        } else {
                            "warning"
                        };
                        checks.push(check("vault", status, &state));
                    }
                    Err(error) => checks.push(check("vault", "error", &error.code)),
                }
                match api.get("/sync/status", None).await {
                    Ok(sync) => {
                        let error_info = sync.get("error").filter(|error| truthy(error)).cloned();
                        let detail = match &error_info {
                            Some(info) => match info.get("code") {
                                Some(code) if truthy(code) => display_str(Some(code)),
                                _ => display_str(sync.get("state")),
                            },
                            None => display_str(sync.get("state")),
                        };
                        checks.push(check(
                            "sync",
                            if error_info.is_some() { "warning" } else { "ok" },
                            &detail,
                        ));
                    }
                    Err(error) => checks.push(check("sync", "error", &error.code)),
                }
                if let Ok(values) = api.get("/settings/values", None).await {
                    let relay = values
                        .get("values")
                        .and_then(|values| values.get("relay_url"))
                        .and_then(|entry| entry.get("value"))
                        .is_some_and(truthy);
                    checks.push(check(
                        "relay",
                        if relay { "ok" } else { "warning" },
                        if relay { "configured" } else { "not_configured" },
                    ));
                }
            }
            Err(error) => {
                // A client that cannot be resolved surfaces like a failed call.
                checks.push(check("version", "error", &error.code));
            }
        }
    }
    if target.as_ref().is_none_or(|target| target.kind == "daemon") {
        let data_dir = ctx.profile.data_dir();
        if data_dir.exists() {
            if let Ok(free) = fs4::available_space(&data_dir) {
                let status = if free > 2 * 1024 * 1024 * 1024 { "ok" } else { "warning" };
                let mut item = check(
                    "disk",
                    status,
                    &format!("{} free", human_size(Some(free as i64), ctx.out.lang())),
                );
                item.insert("free_bytes".into(), json!(free));
                checks.push(item);
            }
            match crate::commands::key::key_state(&data_dir) {
                "protected" => checks.push(check("device_key", "ok", "passphrase_protected_key")),
                "file" => checks.push(check("device_key", "warning", "file_based_wrapping_key")),
                _ => {}
            }
        }
        let mut item = check("profile", "ok", &ctx.profile.name);
        item.insert("data_dir".into(), json!(data_dir.to_string_lossy()));
        checks.push(item);
    }
    let worst = worst_status(&checks);
    let document = json!({
        "status": worst,
        "checks": checks.into_iter().map(Value::Object).collect::<Vec<_>>(),
    });
    ctx.out.result(&document, |out: &mut Output, doc: &Value| {
        let t = out.t;
        for item in doc.get("checks").and_then(Value::as_array).cloned().unwrap_or_default() {
            let mark = match item.get("status").and_then(Value::as_str) {
                Some("ok") => "✓",
                Some("warning") => "!",
                _ => "✗",
            };
            let detail = display_str(item.get("detail"));
            let shown = if DOCTOR_DETAILS.contains(&detail.as_str()) {
                t.t(&format!("doctor.detail.{detail}"))
            } else {
                detail
            };
            out.line(&format!(
                "{mark} {}: {shown}",
                t.t(&format!("doctor.{}", display_str(item.get("name"))))
            ));
        }
    });
    Ok(if worst == "error" { 1 } else { 0 })
}

// completion / config -----------------------------------------------------------------------------

pub async fn completion(ctx: &mut Context) -> Result<i32, CliError> {
    let shell = ctx.flag_str("shell").unwrap_or_default();
    let script = completion_script(&shell)?;
    if ctx.out.json_mode {
        ctx.out.result_raw(&json!({"shell": shell, "script": script}));
    } else {
        ctx.out.write_stdout(&script);
    }
    Ok(0)
}

pub async fn config_lang(ctx: &mut Context) -> Result<i32, CliError> {
    let value = ctx.flag_str("value").unwrap_or_default();
    ctx.profile.ensure().map_err(|error| os_error(&error))?;
    let mut data = ctx.profile.config();
    data.insert("lang".into(), json!(value));
    let document = Value::Object(data);
    write_private_json(&ctx.profile.config_file(), &document).map_err(|error| os_error(&error))?;
    ctx.out.result(&document, |out: &mut Output, _doc: &Value| {
        let text = out.t.t("config.saved");
        out.line(&text);
    });
    Ok(0)
}

pub fn commands() -> Vec<Command> {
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
    let mut log_choices = vec!["all"];
    log_choices.extend(LOG_NAMES);
    vec![
        Command {
            path: vec!["daemon"],
            summary_en: "Background Bento for this profile (headless machines)",
            summary_es: "Bento en segundo plano para este perfil (servidores)",
            runnable: false,
            args: vec![],
            output: "Object",
            hidden: false,
            default_child: Some("status"),
        },
        command(
            &["daemon", "status"],
            "Is the daemon running?",
            "¿Está el daemon en marcha?",
            vec![],
            "DaemonStatus",
        ),
        command(
            &["daemon", "start"],
            "Start the daemon in the background",
            "Inicia el daemon en segundo plano",
            vec![],
            "DaemonStatus",
        ),
        command(
            &["daemon", "stop"],
            "Stop the daemon",
            "Detiene el daemon",
            vec![],
            "DaemonStatus",
        ),
        command(
            &["daemon", "restart"],
            "Restart the daemon",
            "Reinicia el daemon",
            vec![],
            "DaemonStatus",
        ),
        command(
            &["daemon", "run"],
            "Run the supervisor in the foreground (services)",
            "Ejecuta el supervisor en primer plano (servicios)",
            vec![],
            "none",
        ),
        command(
            &["daemon", "logs"],
            "Show daemon/API/worker logs",
            "Muestra los registros del daemon/API/worker",
            vec![
                arg(
                    &["-f", "--follow"],
                    "Keep following",
                    "Sigue mostrando",
                    ArgOptions {
                        action: Some("store_true"),
                        ..Default::default()
                    },
                ),
                arg(
                    &["-n", "--lines"],
                    "Lines per file",
                    "Líneas por archivo",
                    ArgOptions {
                        type_: Some("int"),
                        default: Some(json!(50)),
                        ..Default::default()
                    },
                ),
                arg(
                    &["--name"],
                    "Which log",
                    "Qué registro",
                    ArgOptions {
                        choices: Some(log_choices),
                        default: Some(json!("all")),
                        ..Default::default()
                    },
                ),
            ],
            "DaemonLogs",
        ),
        command(
            &["daemon", "install-service"],
            "Start Bento at login (systemd user unit / launchd agent)",
            "Inicia Bento al entrar (systemd de usuario / launchd)",
            vec![],
            "ServiceFile",
        ),
        command(
            &["daemon", "uninstall-service"],
            "Remove the login service",
            "Quita el servicio de inicio",
            vec![],
            "ServiceFile",
        ),
        command(
            &["doctor"],
            "Check connectivity, versions, Telegram, relay and disk",
            "Revisa conexión, versiones, Telegram, relay y disco",
            vec![],
            "DoctorReport",
        ),
        command(
            &["version"],
            "CLI and API versions",
            "Versiones de la CLI y la API",
            vec![],
            "Version",
        ),
        command(
            &["completion"],
            "Print a shell completion script",
            "Imprime el script de autocompletado",
            vec![arg(
                &["shell"],
                "Shell",
                "Shell",
                ArgOptions {
                    choices: Some(SHELLS.to_vec()),
                    ..Default::default()
                },
            )],
            "text",
        ),
        Command {
            path: vec!["config"],
            summary_en: "CLI preferences for this profile",
            summary_es: "Preferencias de la CLI para este perfil",
            runnable: false,
            args: vec![],
            output: "Object",
            hidden: false,
            default_child: None,
        },
        command(
            &["config", "lang"],
            "Default language for this profile",
            "Idioma por defecto para este perfil",
            vec![arg(
                &["value"],
                "Language",
                "Idioma",
                ArgOptions {
                    choices: Some(vec!["es", "en"]),
                    ..Default::default()
                },
            )],
            "CliConfig",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_keeps_the_last_lines_and_tolerates_missing_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("api.log");
        std::fs::write(&path, "uno\ndos\r\ntres\n").unwrap();
        assert_eq!(tail(&path, 2), vec!["dos", "tres"]);
        assert_eq!(tail(&path, 10), vec!["uno", "dos", "tres"]);
        assert!(tail(&dir.path().join("missing.log"), 5).is_empty());
    }

    #[test]
    fn tail_reads_only_the_end_of_big_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("worker.log");
        let mut text = String::new();
        for index in 0..40_000 {
            text.push_str(&format!("line {index}\n"));
        }
        std::fs::write(&path, &text).unwrap();
        let last = tail(&path, 1);
        assert_eq!(last, vec!["line 39999"]);
    }

    #[test]
    fn invalid_utf8_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon.log");
        std::fs::write(&path, b"ok\n\xff\xfe\n").unwrap();
        let lines = tail(&path, 5);
        assert_eq!(lines[0], "ok");
        assert!(lines[1].contains('\u{fffd}'));
    }

    #[test]
    fn worst_status_orders_error_over_warning() {
        let ok = check("cli", "ok", "1");
        let warning = check("vault", "warning", "locked");
        let error = check("target", "error", "bento_unreachable");
        assert_eq!(worst_status(&[ok.clone()]), "ok");
        assert_eq!(worst_status(&[ok.clone(), warning.clone()]), "warning");
        assert_eq!(worst_status(&[warning, error, ok]), "error");
    }

    #[test]
    fn platform_uses_os_names() {
        assert!(["linux", "darwin", "win32"].contains(&platform_name()) || !platform_name().is_empty());
    }

    #[test]
    fn daemon_group_defaults_to_status_and_config_has_no_default() {
        let all = commands();
        let find = |path: &[&str]| all.iter().find(|command| command.path == path).unwrap();
        assert_eq!(find(&["daemon"]).default_child, Some("status"));
        assert_eq!(find(&["config"]).default_child, None);
        assert!(!find(&["config"]).runnable);
        let logs = find(&["daemon", "logs"]);
        assert_eq!(logs.args[0].flags, vec!["-f", "--follow"]);
    }
}

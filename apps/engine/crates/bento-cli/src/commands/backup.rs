//! Backup: watched folders and the backup policy.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::catalog::{Arg, ArgOptions, Command, arg};
use crate::commands::common::{cell, date_text, get_str, list, map_of, merged, obj, s, size_text, truthy};
use crate::commands::space_scope::{
    PERSONAL, can_ask, chosen_space, id_of, is_shared, needs_confirmation, space_name, space_names,
};
use crate::context::Context;
use crate::errors::{CliError, usage};
use crate::i18n::display_str;
use crate::output::Output;

/// `Path(text).expanduser()`.
pub fn expand_user(text: &str) -> PathBuf {
    if text == "~" {
        return dirs::home_dir().unwrap_or_else(|| PathBuf::from(text));
    }
    if let Some(rest) = text.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    PathBuf::from(text)
}

/// `Path.resolve()` (non-strict): canonicalize the longest existing prefix and append the rest.
pub fn resolve_path(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    if let Ok(canonical) = absolute.canonicalize() {
        return canonical;
    }
    let mut tail = Vec::new();
    let mut current = absolute.clone();
    loop {
        if let Ok(canonical) = current.canonicalize() {
            let mut result = canonical;
            for part in tail.iter().rev() {
                result.push(part);
            }
            return result;
        }
        match (
            current.file_name().map(ToOwned::to_owned),
            current.parent().map(Path::to_path_buf),
        ) {
            (Some(name), Some(parent)) => {
                tail.push(name);
                current = parent;
            }
            _ => return absolute,
        }
    }
}

fn file_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn space_of(source: &Value) -> String {
    get_str(source, "space_id").unwrap_or_else(|| PERSONAL.to_owned())
}

/// Files that were only in a space that ended, or on their way there: nobody backs them up until a space is chosen.
fn ended_files(source: &Value) -> i64 {
    source.get("space_ended_files").and_then(Value::as_i64).unwrap_or(0)
}

fn lost_its_space(source: &Value) -> bool {
    ended_files(source) > 0 || source.get("error").and_then(Value::as_str) == Some("space_ended")
}

/// Prints folders; people also see the space of each one, when any goes to a shared space.
async fn show(ctx: &mut Context, document: &Value, sources: Vec<Value>) {
    let shared = sources.iter().any(|source| space_of(source) != PERSONAL);
    let names = if shared && !ctx.out.json_mode {
        Some(space_names(ctx).await.unwrap_or_default())
    } else {
        None
    };
    ctx.out
        .result(document, |out, _| render_sources(out, &sources, names.as_ref()));
}

async fn show_one(ctx: &mut Context, source: &Value) {
    show(ctx, source, vec![source.clone()]).await;
}

fn render_sources(out: &mut Output, sources: &[Value], names: Option<&HashMap<String, String>>) {
    let mut rows = Vec::new();
    for source in sources {
        let path = source.get("path").map(display_str).unwrap_or_default();
        let label = match source.get("label").filter(|value| truthy(value)) {
            Some(label) => display_str(label),
            None => file_name(&path),
        };
        let state = if source.get("enabled").is_some_and(truthy) {
            let state = source.get("state").map_or_else(|| "None".to_owned(), display_str);
            out.t.t(&format!("backup.state.{state}"))
        } else {
            out.t.t("backup.disabled")
        };
        let done = source.get("files_done").map_or_else(|| "0".to_owned(), display_str);
        let total = source.get("files_total").map_or_else(|| "0".to_owned(), display_str);
        let mut row = vec![
            label,
            path,
            state,
            format!("{done}/{total}"),
            size_text(out, source.get("bytes_pending")),
            date_text(source.get("last_scan_at")),
            cell(source.get("id")),
        ];
        if let Some(names) = names {
            let id = space_of(source);
            row.push(names.get(&id).cloned().unwrap_or(id));
        }
        rows.push(row);
    }
    let mut columns = vec!["name", "folder", "state", "files", "pending", "scanned", "id"];
    if names.is_some() {
        columns.push("space");
    }
    let headers: Vec<String> = columns.iter().map(|name| out.t.t(&format!("col.{name}"))).collect();
    let empty = out.t.t("backup.empty");
    out.table(&headers, &rows, Some(&empty));
    for source in sources.iter().filter(|source| lost_its_space(source)) {
        let text = out.t.t_with(
            "backup.space_ended",
            &[
                ("path", cell(source.get("path"))),
                ("count", ended_files(source).to_string()),
            ],
        );
        out.note(&text);
    }
}

pub async fn ls(ctx: &mut Context) -> Result<i32, CliError> {
    let data = ctx.api().await?.get("/backup/sources", None).await?;
    let sources = list(&data, "items");
    show(ctx, &data, sources).await;
    Ok(0)
}

/// Other people will see what is in this folder: `--yes`, or a yes on a terminal, with the number of files that go
/// besides the new ones.
fn confirm_shared(ctx: &mut Context, space: &Value, directory: &str, ended: i64) -> Result<(), CliError> {
    let name = space_name(&ctx.t, space);
    let key = if ended > 0 {
        "backup.shared_question_ended"
    } else {
        "backup.shared_question"
    };
    let question = ctx.t.t_with(
        key,
        &[
            ("space", name.clone()),
            ("path", directory.to_owned()),
            ("count", ended.to_string()),
        ],
    );
    if ctx.yes() || can_ask(ctx) {
        return ctx.require_confirmation("backup add", &question);
    }
    Err(needs_confirmation(
        "backup add",
        "Everybody in this space will see the files of the folder; pass --yes to confirm",
        map_of(vec![
            ("reason", s("shared_space")),
            ("space_id", s(id_of(space))),
            ("space", s(name)),
            ("space_ended_files", Value::from(ended)),
        ]),
    ))
}

/// `PATCH` with `space_id` and nothing else, except the start point that `--include-existing` clears: choosing a space
/// is its own request, and it also sends there the files that were left without one.
async fn choose_space(
    ctx: &mut Context,
    source: Value,
    space: &Value,
    directory: &str,
    include_existing: bool,
) -> Result<Value, CliError> {
    let space_id = id_of(space);
    if space_of(&source) == space_id && !lost_its_space(&source) && !include_existing {
        return Ok(source);
    }
    if is_shared(space) {
        confirm_shared(ctx, space, directory, ended_files(&source))?;
    }
    let mut patch = map_of(vec![("space_id", s(space_id))]);
    if include_existing {
        patch.insert("since_ms".to_owned(), Value::Null);
    }
    let id = cell(source.get("id"));
    ctx.api()
        .await?
        .patch(&format!("/backup/sources/{id}"), Some(Value::Object(patch)))
        .await
}

/// "Solo las fotos nuevas": a folder of a shared space starts from now.
fn note_only_new(ctx: &mut Context, source: &Value) {
    if space_of(source) != PERSONAL && source.get("since_ms").is_some_and(|since| !since.is_null()) {
        let text = ctx.t.t("backup.only_new");
        ctx.out.note(&text);
    }
}

pub async fn add(ctx: &mut Context) -> Result<i32, CliError> {
    let directory = expand_user(&ctx.flag_str("directory").unwrap_or_default());
    if !directory.is_dir() {
        return Err(usage(
            "Not a local directory",
            map_of(vec![("directory", s(directory.to_string_lossy().into_owned()))]),
        ));
    }
    let absolute = resolve_path(&directory).to_string_lossy().into_owned();
    let label = ctx.flag_str("label").filter(|label| !label.is_empty());
    // Without `--space` nothing here names one: a folder that goes to a shared space keeps going there.
    let space = chosen_space(ctx).await?;
    let include_existing = ctx.flag_bool("include_existing");
    if include_existing && space.as_ref().map(id_of).as_deref() != Some(PERSONAL) {
        return Err(usage(&ctx.t.t("backup.include_existing_personal"), Map::new()));
    }
    let sources = ctx.api().await?.get("/backup/sources", None).await?;
    let existing = list(&sources, "items")
        .into_iter()
        .find(|source| same(source.get("path"), &absolute));
    if let Some(mut existing) = existing {
        if let Some(space) = &space {
            existing = choose_space(ctx, existing, space, &absolute, include_existing).await?;
        }
        if let Some(label) = &label {
            if existing.get("label").and_then(Value::as_str) != Some(label.as_str()) {
                let id = existing.get("id").map(display_str).unwrap_or_default();
                existing = ctx
                    .api()
                    .await?
                    .patch(&format!("/backup/sources/{id}"), Some(json!({ "label": label })))
                    .await?;
            }
        }
        let document = Value::Object(merged(obj(existing), map_of(vec![("existing", Value::Bool(true))])));
        show_one(ctx, &document).await;
        note_only_new(ctx, &document);
        return Ok(0);
    }
    if let Some(space) = space.as_ref().filter(|space| is_shared(space)) {
        confirm_shared(ctx, space, &absolute, 0)?;
    }
    let mut body = map_of(vec![("path", s(absolute))]);
    if let Some(space) = &space {
        body.insert("space_id".to_owned(), s(id_of(space)));
    }
    if let Some(label) = label {
        body.insert("label".to_owned(), s(label));
    }
    let source = ctx
        .api()
        .await?
        .post("/backup/sources", Some(Value::Object(body)))
        .await?;
    let document = Value::Object(merged(obj(source), map_of(vec![("existing", Value::Bool(false))])));
    show_one(ctx, &document).await;
    note_only_new(ctx, &document);
    let hint = ctx.t.t("backup.added_hint");
    ctx.out.note(&hint);
    Ok(0)
}

fn same(left: Option<&Value>, right: &str) -> bool {
    let Some(Value::String(left)) = left else {
        return false;
    };
    resolve_path(Path::new(left)) == resolve_path(Path::new(right))
}

pub async fn remove(ctx: &mut Context) -> Result<i32, CliError> {
    let id = ctx.flag_str("id").unwrap_or_default();
    let data = ctx.api().await?.delete(&format!("/backup/sources/{id}"), None).await?;
    let document = Value::Object(merged(obj(data), map_of(vec![("id", s(id))])));
    ctx.out.result(&document, |out, _| {
        let text = out.t.t("backup.removed");
        out.line(&text);
    });
    Ok(0)
}

async fn set_enabled(ctx: &mut Context, enabled: bool) -> Result<i32, CliError> {
    let id = ctx.flag_str("id").unwrap_or_default();
    let source = ctx
        .api()
        .await?
        .patch(&format!("/backup/sources/{id}"), Some(json!({ "enabled": enabled })))
        .await?;
    show_one(ctx, &source).await;
    Ok(0)
}

pub async fn enable(ctx: &mut Context) -> Result<i32, CliError> {
    set_enabled(ctx, true).await
}

pub async fn disable(ctx: &mut Context) -> Result<i32, CliError> {
    set_enabled(ctx, false).await
}

pub async fn scan(ctx: &mut Context) -> Result<i32, CliError> {
    let id = ctx.flag_str("id").unwrap_or_default();
    let source = ctx
        .api()
        .await?
        .post(&format!("/backup/sources/{id}/scan"), None)
        .await?;
    show_one(ctx, &source).await;
    Ok(0)
}

pub async fn suggestions(ctx: &mut Context) -> Result<i32, CliError> {
    let data = ctx.api().await?.get("/backup/suggestions", None).await?;
    ctx.out.result(&data, |out, doc| {
        let headers = vec![out.t.t("col.name"), out.t.t("col.folder"), out.t.t("col.kind")];
        let rows: Vec<Vec<String>> = list(doc, "items")
            .iter()
            .map(|item| vec![cell(item.get("label")), cell(item.get("path")), cell(item.get("kind"))])
            .collect();
        let empty = out.t.t("backup.no_suggestions");
        out.table(&headers, &rows, Some(&empty));
    });
    Ok(0)
}

pub async fn policy(ctx: &mut Context) -> Result<i32, CliError> {
    let pause = ctx.flag_bool("pause");
    let resume = ctx.flag_bool("resume");
    let mut patch = Map::new();
    if pause && resume {
        return Err(usage("Use --pause or --resume, not both", Map::new()));
    }
    if pause {
        patch.insert("paused".to_owned(), Value::Bool(true));
    }
    if resume {
        patch.insert("paused".to_owned(), Value::Bool(false));
    }
    if let Some(on_battery) = ctx.flag_str("pause_on_battery") {
        patch.insert("pause_on_battery".to_owned(), Value::Bool(on_battery == "on"));
    }
    if let Some(kbps) = ctx.flag_i64("bandwidth_kbps") {
        if kbps < 0 {
            return Err(usage("--bandwidth-kbps must be 0 (unlimited) or more", Map::new()));
        }
        patch.insert("bandwidth_limit_kbps".to_owned(), Value::from(kbps));
    }
    let client = ctx.api().await?;
    let data = if patch.is_empty() {
        client.get("/backup/policy", None).await?
    } else {
        client.patch("/backup/policy", Some(Value::Object(patch))).await?
    };
    ctx.out.result(&data, |out, doc| {
        let yes_no = |out: &Output, key: &str| {
            if doc.get(key).is_some_and(truthy) {
                out.t.t("yes")
            } else {
                out.t.t("no")
            }
        };
        let limit = doc.get("bandwidth_limit_kbps").filter(|value| truthy(value));
        let bandwidth = match limit {
            None => out.t.t("backup.policy.unlimited"),
            Some(limit) => format!("{} kbps", display_str(limit)),
        };
        let effective = if doc.get("effective_paused").is_some_and(truthy) {
            out.t.t("backup.policy.paused_now")
        } else {
            out.t.t("backup.policy.active")
        };
        let pairs = vec![
            (out.t.t("backup.policy.paused"), Some(yes_no(out, "paused"))),
            (
                out.t.t("backup.policy.pause_on_battery"),
                Some(yes_no(out, "pause_on_battery")),
            ),
            (out.t.t("backup.policy.bandwidth"), Some(bandwidth)),
            (out.t.t("backup.policy.on_battery"), Some(yes_no(out, "on_battery"))),
            (out.t.t("backup.policy.effective"), Some(effective)),
        ];
        out.fields(&pairs);
    });
    Ok(0)
}

fn id_arg() -> Arg {
    arg(
        &["id"],
        "Backup source id",
        "Id de la carpeta respaldada",
        ArgOptions {
            metavar: Some("ID"),
            ..Default::default()
        },
    )
}

fn command(
    path: Vec<&'static str>,
    summary_en: &'static str,
    summary_es: &'static str,
    args: Vec<Arg>,
    output: &'static str,
) -> Command {
    Command {
        path,
        summary_en,
        summary_es,
        runnable: true,
        args,
        output,
        hidden: false,
        default_child: None,
    }
}

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            path: vec!["backup"],
            summary_en: "Automatic backup of local folders",
            summary_es: "Respaldo automático de carpetas locales",
            runnable: false,
            args: vec![],
            output: "Object",
            hidden: false,
            default_child: Some("ls"),
        },
        command(
            vec!["backup", "ls"],
            "List backed-up folders",
            "Lista las carpetas respaldadas",
            vec![],
            "BackupSources",
        ),
        command(
            vec!["backup", "add"],
            "Back up a local folder (idempotent); --space chooses or changes where its photos and files go",
            "Respalda una carpeta local (idempotente); --space elige o cambia adónde van sus fotos y archivos",
            vec![
                arg(
                    &["directory"],
                    "Local directory",
                    "Carpeta local",
                    ArgOptions {
                        metavar: Some("DIR"),
                        ..Default::default()
                    },
                ),
                arg(
                    &["--label"],
                    "Display name",
                    "Nombre visible",
                    ArgOptions {
                        metavar: Some("L"),
                        ..Default::default()
                    },
                ),
                arg(
                    &["--include-existing"],
                    "With --space personal, also what the folder had before (a shared space only gets new files)",
                    "Con --space personal, también lo que la carpeta ya tenía (a un espacio compartido solo va lo nuevo)",
                    ArgOptions {
                        action: Some("store_true"),
                        ..Default::default()
                    },
                ),
            ],
            "BackupSource",
        ),
        command(
            vec!["backup", "remove"],
            "Stop backing up a folder (uploaded files stay)",
            "Deja de respaldar una carpeta (lo subido se conserva)",
            vec![id_arg()],
            "BackupRemoved",
        ),
        command(
            vec!["backup", "enable"],
            "Resume a backed-up folder",
            "Reactiva una carpeta respaldada",
            vec![id_arg()],
            "BackupSource",
        ),
        command(
            vec!["backup", "disable"],
            "Pause a backed-up folder",
            "Pausa una carpeta respaldada",
            vec![id_arg()],
            "BackupSource",
        ),
        command(
            vec!["backup", "scan"],
            "Rescan a backed-up folder now",
            "Vuelve a revisar una carpeta ahora",
            vec![id_arg()],
            "BackupSource",
        ),
        command(
            vec!["backup", "suggestions"],
            "Suggested folders (Pictures, Documents…)",
            "Carpetas sugeridas (Imágenes, Documentos…)",
            vec![],
            "BackupSuggestions",
        ),
        command(
            vec!["backup", "policy"],
            "Show or change the backup policy",
            "Muestra o cambia la política de respaldo",
            vec![
                arg(
                    &["--pause"],
                    "Pause all backups",
                    "Pausa todos los respaldos",
                    ArgOptions {
                        action: Some("store_true"),
                        ..Default::default()
                    },
                ),
                arg(
                    &["--resume"],
                    "Resume backups",
                    "Reanuda los respaldos",
                    ArgOptions {
                        action: Some("store_true"),
                        ..Default::default()
                    },
                ),
                arg(
                    &["--pause-on-battery"],
                    "Pause on battery",
                    "Pausar con batería",
                    ArgOptions {
                        choices: Some(vec!["on", "off"]),
                        ..Default::default()
                    },
                ),
                arg(
                    &["--bandwidth-kbps"],
                    "Upload limit in kbps (0 = unlimited)",
                    "Límite de subida en kbps (0 = sin límite)",
                    ArgOptions {
                        type_: Some("int"),
                        metavar: Some("N"),
                        ..Default::default()
                    },
                ),
            ],
            "BackupPolicy",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_compares_resolved_paths() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_string_lossy().into_owned();
        let dotted = format!("{path}/./");
        assert!(same(Some(&Value::String(path.clone())), &dotted));
        assert!(!same(Some(&Value::Null), &path));
        assert!(!same(Some(&json!(1)), &path));
    }

    #[test]
    fn resolve_path_keeps_missing_tails() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("a").join("b");
        assert!(resolve_path(&missing).ends_with("a/b"));
    }

    #[test]
    fn expand_user_handles_plain_paths() {
        assert_eq!(expand_user("/tmp/x"), PathBuf::from("/tmp/x"));
    }

    #[tokio::test]
    async fn add_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let resolved = resolve_path(dir.path()).to_string_lossy().into_owned();
        let source = json!({
            "id": "src_1", "path": resolved, "label": "Docs", "enabled": true, "state": "idle",
            "files_total": 0, "files_done": 0, "files_pending": 0, "bytes_pending": 0,
            "last_scan_at": null, "error": null
        });
        let api = crate::commands::test_support::FakeApi::start().await;
        api.on("GET", "/backup/sources", vec![json!({"items": [source]}).into()]);
        let directory = dir.path().to_string_lossy().into_owned();
        let result = api.cli(&["backup", "add", &directory, "--json"], "").await;
        assert_eq!(result.code, 0, "{}", result.stderr);
        assert_eq!(result.json()["existing"], json!(true));
        assert!(api.calls("POST", "/backup/sources").is_empty());
    }

    #[tokio::test]
    async fn policy_rejects_pause_and_resume_together() {
        let api = crate::commands::test_support::FakeApi::start().await;
        let result = api
            .cli(&["backup", "policy", "--pause", "--resume", "--json"], "")
            .await;
        assert_eq!(result.code, 2);
        assert!(api.requests().is_empty());
    }
}

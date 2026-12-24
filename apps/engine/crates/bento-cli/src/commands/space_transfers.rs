//! Copy and move between spaces: `bento spaces transfer` and `bento spaces transfers`
//! (`docs/api/shared-spaces-contract.md` § 7 and § 13).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::catalog::{Arg, ArgOptions, Command, arg};
use crate::commands::common::{
    cell, date_text, folder_id_of, get_str, get_truthy, item_id, list, map_of, paths_for, require_folder, resolve,
    resolve_ref_in, s,
};
use crate::commands::space_scope::{
    PERSONAL, chosen_space_id, find_space, id_of, is_shared, space_mismatch, space_name, space_names,
};
use crate::commands::spaces::{command, option, positional, switch};
use crate::context::Context;
use crate::errors::{CliError, EXIT_PARTIAL, usage};
use crate::output::Output;
use crate::paths::parse_ref;

/// Files and folders together, in one transfer.
const MAX_IDS: usize = 2_000;
const POLL_SECONDS: f64 = if cfg!(test) { 0.0 } else { 1.0 };
/// Seconds between progress lines for people.
const NOTE_SECONDS: u64 = 5;
/// Starting and undoing walk whole folders before they answer.
const START_TIMEOUT: f64 = 120.0;

/// What `item` is in: the engine leaves nothing out for a shared space.
fn space_of(resolved: &Map<String, Value>) -> String {
    ["asset", "folder"]
        .iter()
        .filter_map(|section| resolved.get(*section))
        .find_map(|item| get_str(item, "space_id"))
        .unwrap_or_else(|| PERSONAL.to_owned())
}

struct Selection {
    asset_ids: Vec<String>,
    folder_ids: Vec<String>,
}

fn too_many(ctx: &Context, count: usize) -> CliError {
    usage(
        &ctx.t.t_with("transfers.too_many", &[("max", MAX_IDS.to_string())]),
        map_of(vec![("count", json!(count)), ("max", json!(MAX_IDS))]),
    )
}

fn same_space(ctx: &Context, id: &str) -> CliError {
    usage(&ctx.t.t("transfers.same_space"), map_of(vec![("space_id", s(id))]))
}

/// The files and folders of PATH…, all in one space and none in the target.
async fn select(ctx: &mut Context, paths: &[String], target_id: &str) -> Result<Selection, CliError> {
    if paths.len() > MAX_IDS {
        return Err(too_many(ctx, paths.len()));
    }
    let asked = chosen_space_id(ctx).await?;
    if asked.as_deref() == Some(target_id) {
        return Err(same_space(ctx, target_id));
    }
    let mut source: Option<String> = asked;
    let mut selection = Selection {
        asset_ids: Vec::new(),
        folder_ids: Vec::new(),
    };
    for path in paths {
        let resolved = resolve(ctx, path).await?;
        let Some(id) = item_id(&resolved) else {
            return Err(usage(
                &ctx.t.t("transfers.no_root"),
                map_of(vec![("path", s(path.clone()))]),
            ));
        };
        // Without `--space` an `id:` may be of any space.
        let space = space_of(&resolved);
        if space == target_id {
            return Err(same_space(ctx, target_id));
        }
        let expected = source.get_or_insert_with(|| space.clone());
        if *expected != space {
            return Err(space_mismatch(expected, &space));
        }
        let ids = if resolved.get("kind").and_then(Value::as_str) == Some("folder") {
            &mut selection.folder_ids
        } else {
            &mut selection.asset_ids
        };
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    Ok(selection)
}

pub async fn transfer(ctx: &mut Context) -> Result<i32, CliError> {
    let moving = ctx.flag_bool("move");
    let (wait, no_wait) = (ctx.flag_bool("wait"), ctx.flag_bool("no_wait"));
    if wait && no_wait {
        return Err(usage(&ctx.t.t("transfers.wait_or_not"), Map::new()));
    }
    let to = ctx.flag_str("to").unwrap_or_default();
    let target = find_space(ctx, &to).await?;
    let target_id = id_of(&target);
    let paths = ctx.flag_list("paths");
    let selection = select(ctx, &paths, &target_id).await?;
    let folder_id = match ctx.flag_str("folder") {
        Some(folder) => {
            let reference = parse_ref(&folder)?;
            let resolved = require_folder(resolve_ref_in(ctx, &reference, Some(target_id.clone())).await?)?;
            folder_id_of(&resolved)
        }
        None => None,
    };
    if is_shared(&target) {
        let text = ctx
            .t
            .t_with("transfers.who_sees", &[("space", space_name(&ctx.t, &target))]);
        ctx.out.note(&text);
    }
    let mut body = map_of(vec![
        ("asset_ids", json!(selection.asset_ids)),
        ("folder_ids", json!(selection.folder_ids)),
        ("target_space_id", s(target_id)),
        ("mode", s(if moving { "move" } else { "copy" })),
    ]);
    if let Some(folder_id) = folder_id {
        body.insert("target_folder_id".to_owned(), s(folder_id));
    }
    let timeout = ctx.timeout().max(START_TIMEOUT);
    let api = ctx.api().await?;
    let started = api
        .request(
            "POST",
            "/spaces/transfer",
            None,
            Some(Value::Object(body)),
            Some(timeout),
        )
        .await?;
    let id = cell(started.get("transfer_id"));
    let transfer = if no_wait {
        api.get(&format!("/spaces/transfers/{id}"), None).await?
    } else {
        follow(ctx, &id, wait).await?
    };
    finish(ctx, &transfer).await
}

fn count(transfer: &Value, key: &str) -> i64 {
    transfer.get(key).and_then(Value::as_i64).unwrap_or(0)
}

fn is_running(transfer: &Value) -> bool {
    transfer.get("state").and_then(Value::as_str) == Some("running")
}

/// A move whose copies are all there: what is left is their upload, which may take long and needs nobody.
fn only_uploading(transfer: &Value) -> bool {
    is_running(transfer)
        && transfer.get("mode").and_then(Value::as_str) == Some("move")
        && count(transfer, "copied") > 0
        && count(transfer, "copied") + count(transfer, "failed") + count(transfer, "cancelled")
            >= count(transfer, "total")
}

/// Until it ends or, for a move and without `to_the_end`, until everything is copied. `--timeout` stops looking; the
/// transfer goes on.
async fn follow(ctx: &mut Context, id: &str, to_the_end: bool) -> Result<Value, CliError> {
    let deadline = ctx
        .flag_f64("timeout")
        .filter(|limit| *limit > 0.0)
        .map(|limit| Instant::now() + Duration::from_secs_f64(limit));
    let api = ctx.api().await?;
    let mut last: Option<Value> = None;
    let mut noted = Instant::now();
    loop {
        let transfer = api.get(&format!("/spaces/transfers/{id}"), None).await?;
        let mut event = Map::new();
        for key in ["id", "mode", "state", "total", "copied", "done", "failed", "cancelled"] {
            event.insert(key.to_owned(), transfer.get(key).cloned().unwrap_or(Value::Null));
        }
        let event = Value::Object(event);
        if last.as_ref() != Some(&event) {
            ctx.out.event("space_transfer", event.clone());
            last = Some(event);
        }
        if !is_running(&transfer)
            || (!to_the_end && only_uploading(&transfer))
            || deadline.is_some_and(|deadline| Instant::now() >= deadline)
        {
            return Ok(transfer);
        }
        if noted.elapsed() >= Duration::from_secs(NOTE_SECONDS) {
            let text = ctx.t.t_with("transfers.progress", &progress_params(&transfer));
            ctx.out.note(&text);
            noted = Instant::now();
        }
        tokio::time::sleep(Duration::from_secs_f64(POLL_SECONDS)).await;
    }
}

fn progress_params(transfer: &Value) -> [(&'static str, String); 2] {
    [
        ("copied", cell(transfer.get("copied"))),
        ("total", cell(transfer.get("total"))),
    ]
}

/// What a person needs besides the DTO: names of spaces and of the files that failed.
#[derive(Default)]
struct Labels {
    spaces: HashMap<String, String>,
    paths: HashMap<String, String>,
}

impl Labels {
    /// Best effort: without them the ids are shown.
    async fn read(ctx: &mut Context, transfers: &[Value]) -> Self {
        if ctx.out.json_mode {
            return Self::default();
        }
        let ids: Vec<String> = transfers
            .iter()
            .flat_map(|transfer| list(transfer, "failures"))
            .filter_map(|failure| get_str(&failure, "asset_id"))
            .collect();
        Self {
            spaces: space_names(ctx).await.unwrap_or_default(),
            paths: paths_for(ctx, &ids).await.unwrap_or_default(),
        }
    }

    fn space(&self, transfer: &Value, key: &str) -> String {
        let id = cell(transfer.get(key));
        self.spaces.get(&id).cloned().unwrap_or(id)
    }
}

fn summary(out: &Output, transfer: &Value, labels: &Labels) -> String {
    let moving = transfer.get("mode").and_then(Value::as_str) == Some("move");
    let key = if get_truthy(transfer, "undone_at").is_some() {
        "transfers.undone"
    } else if only_uploading(transfer) {
        "transfers.uploading"
    } else {
        match transfer.get("state").and_then(Value::as_str) {
            Some("running") => "transfers.running",
            Some("failed") => "transfers.failed",
            Some("cancelled") => "transfers.cancelled",
            _ if moving => "transfers.moved",
            _ => "transfers.copied",
        }
    };
    let mut params = vec![
        ("space", labels.space(transfer, "target_space_id")),
        ("source", labels.space(transfer, "source_space_id")),
        ("done", cell(transfer.get("done"))),
    ];
    params.extend(progress_params(transfer));
    out.t.t_with(key, &params)
}

fn render_transfer(out: &mut Output, transfer: &Value, labels: &Labels) {
    let t = out.t;
    let text = summary(out, transfer, labels);
    out.line(&text);
    let failures = list(transfer, "failures");
    for failure in &failures {
        let id = cell(failure.get("asset_id"));
        let name = labels.paths.get(&id).cloned().unwrap_or_else(|| format!("id:{id}"));
        let code = cell(failure.get("code"));
        // The failure has no details; some texts name one (the path), which is already here.
        let details = map_of(vec![("path", s(name.clone()))]);
        let reason = t.error_message(&code, &t.t("transfers.failure"), &details);
        out.line(&format!("✗ {name}: {reason}"));
    }
    let more = count(transfer, "failed") - failures.len() as i64;
    if more > 0 {
        out.line(&t.t_with("transfers.more_failures", &[("count", more.to_string())]));
    }
    let id = cell(transfer.get("id"));
    if is_running(transfer) {
        out.note(&t.t_with("transfers.show_hint", &[("id", id.clone())]));
    }
    if get_truthy(transfer, "undoable").is_some() {
        out.note(&t.t_with("transfers.undo_hint", &[("id", id)]));
    }
}

/// Prints a transfer; exit 7 when some files failed.
async fn finish(ctx: &mut Context, transfer: &Value) -> Result<i32, CliError> {
    print(ctx, transfer).await;
    Ok(if count(transfer, "failed") > 0 { EXIT_PARTIAL } else { 0 })
}

async fn print(ctx: &mut Context, transfer: &Value) {
    let labels = Labels::read(ctx, std::slice::from_ref(transfer)).await;
    ctx.out
        .result(transfer, |out, transfer| render_transfer(out, transfer, &labels));
}

fn transfer_path(ctx: &Context) -> String {
    let id = ctx.flag_str("id").unwrap_or_default();
    format!("/spaces/transfers/{}", id.strip_prefix("id:").unwrap_or(&id))
}

pub async fn ls(ctx: &mut Context) -> Result<i32, CliError> {
    let data = ctx.api().await?.get("/spaces/transfers", None).await?;
    // The table shows no failures, so their paths are not read.
    let spaces = if ctx.out.json_mode {
        HashMap::new()
    } else {
        space_names(ctx).await.unwrap_or_default()
    };
    let labels = Labels {
        spaces,
        paths: HashMap::new(),
    };
    ctx.out.result(&data, |out, data| {
        let t = out.t;
        let rows: Vec<Vec<String>> = list(data, "items")
            .iter()
            .map(|transfer| {
                vec![
                    date_text(transfer.get("created_at")),
                    summary(out, transfer, &labels),
                    cell(transfer.get("failed")),
                    t.t(if get_truthy(transfer, "undoable").is_some() {
                        "yes"
                    } else {
                        "no"
                    }),
                    cell(transfer.get("id")),
                ]
            })
            .collect();
        let headers: Vec<String> = ["date", "state", "failed", "undoable", "id"]
            .iter()
            .map(|name| t.t(&format!("col.{name}")))
            .collect();
        let empty = t.t("transfers.empty");
        out.table(&headers, &rows, Some(&empty));
    });
    Ok(0)
}

pub async fn show(ctx: &mut Context) -> Result<i32, CliError> {
    let path = transfer_path(ctx);
    let transfer = ctx.api().await?.get(&path, None).await?;
    print(ctx, &transfer).await;
    Ok(0)
}

pub async fn undo(ctx: &mut Context) -> Result<i32, CliError> {
    let path = format!("{}/undo", transfer_path(ctx));
    let timeout = ctx.timeout().max(START_TIMEOUT);
    let transfer = ctx
        .api()
        .await?
        .request("POST", &path, None, None, Some(timeout))
        .await?;
    print(ctx, &transfer).await;
    Ok(0)
}

pub async fn cancel(ctx: &mut Context) -> Result<i32, CliError> {
    let path = transfer_path(ctx);
    let transfer = ctx.api().await?.delete(&path, None).await?;
    print(ctx, &transfer).await;
    Ok(0)
}

fn id_arg() -> Arg {
    positional("id", "ID", "Transfer id", "Id de la transferencia")
}

pub fn commands() -> Vec<Command> {
    vec![
        command(
            vec!["spaces", "transfer"],
            "Copy or move files and folders to another space (exit 7 if some failed)",
            "Copia o mueve archivos y carpetas a otro espacio (código 7 si alguno falló)",
            vec![
                arg(
                    &["paths"],
                    "Files or folders of the current space (--space), up to 2,000",
                    "Archivos o carpetas del espacio actual (--space), hasta 2.000",
                    ArgOptions {
                        nargs: Some("+"),
                        metavar: Some("PATH"),
                        ..Default::default()
                    },
                ),
                option(
                    "--to",
                    "SPACE",
                    true,
                    "Space that receives them: name, id or personal",
                    "Espacio que los recibe: nombre, id o personal",
                ),
                switch(
                    "--move",
                    "Send the originals to the trash once their copy is safe",
                    "Envía los originales a la papelera cuando su copia esté a salvo",
                ),
                option(
                    "--folder",
                    "PATH",
                    false,
                    "Existing folder of the space that receives them",
                    "Carpeta existente del espacio que los recibe",
                ),
                switch(
                    "--wait",
                    "For a move, also wait until the uploads end",
                    "Al mover, espera también a que terminen las subidas",
                ),
                switch("--no-wait", "Return as soon as it starts", "Vuelve en cuanto empieza"),
            ],
            "SpaceTransfer",
        ),
        Command {
            path: vec!["spaces", "transfers"],
            summary_en: "Copies and moves between spaces",
            summary_es: "Copias y movimientos entre espacios",
            default_child: Some("ls"),
            ..Default::default()
        },
        command(
            vec!["spaces", "transfers", "ls"],
            "List the ones that are running or can be undone",
            "Lista las que están en curso o se pueden deshacer",
            vec![],
            "SpaceTransfers",
        ),
        command(
            vec!["spaces", "transfers", "show"],
            "Show a transfer and what failed",
            "Muestra una transferencia y lo que falló",
            vec![id_arg()],
            "SpaceTransfer",
        ),
        command(
            vec!["spaces", "transfers", "undo"],
            "Undo a transfer: originals come back and copies go to the trash",
            "Deshace una transferencia: vuelven los originales y las copias van a la papelera",
            vec![id_arg()],
            "SpaceTransfer",
        ),
        command(
            vec!["spaces", "transfers", "cancel"],
            "Stop the files that have not started",
            "Detiene los archivos que aún no empezaron",
            vec![id_arg()],
            "SpaceTransfer",
        ),
    ]
}

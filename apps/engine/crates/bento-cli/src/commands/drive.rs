//! Drive: ls, tree, stat, mkdir, mv, rename, rm, open.

use serde_json::{Map, Value, json};

use crate::catalog::{Arg, ArgOptions, Command, arg};
use crate::commands::common::{
    BatchResult, cell, date_text, drive_item, field, folder_id_of, get_truthy, item_id, kind_label, kind_label_value,
    list, map_of, merged, obj, opt, pages, resolve, resolve_folder_ref, resolve_ref, resolved_summary, run_batch, s,
    size_text, truthy,
};
use crate::commands::space_scope::{safe_text, space_param, with_space_id};
use crate::context::Context;
use crate::errors::{CliError, usage};
use crate::i18n::display_str;
use crate::output::Output;
use crate::paths::{join_path, parse_ref};

/// `FOLDERS_FIRST`: folders sort before assets, anything else last.
fn folders_first(kind: Option<&Value>) -> i64 {
    match kind.map(display_str).as_deref() {
        Some("folder") => 0,
        Some("asset") => 1,
        _ => 2,
    }
}

fn section(data: &Map<String, Value>, key: &str) -> Value {
    data.get(key).cloned().unwrap_or(Value::Null)
}

fn text_of(data: &Value, key: &str) -> String {
    data.get(key).map_or_else(|| "None".to_owned(), display_str)
}

// ls ------------------------------------------------------------------------------------------

pub async fn ls(ctx: &mut Context) -> Result<i32, CliError> {
    let path = ctx
        .flag_str("path")
        .filter(|path| !path.is_empty())
        .unwrap_or_else(|| "/".to_owned());
    let resolved = resolve(ctx, &path).await?;
    let parent_path = resolved
        .get("path")
        .filter(|value| truthy(value))
        .map_or_else(|| "/".to_owned(), display_str);
    let document = if resolved.get("kind").and_then(Value::as_str) == Some("asset") {
        let asset = section(&resolved, "asset");
        let entry = map_of(vec![
            ("type", s("asset")),
            ("id", asset.get("id").cloned().unwrap_or(Value::Null)),
            ("name", asset.get("filename").cloned().unwrap_or(Value::Null)),
            ("updated_at", asset.get("updated_at").cloned().unwrap_or(Value::Null)),
            ("asset", asset.clone()),
        ]);
        let item = merged(entry, map_of(vec![("path", s(parent_path.clone()))]));
        Value::Object(map_of(vec![
            ("path", s(parent_path.clone())),
            ("items", Value::Array(vec![Value::Object(item)])),
            ("next_cursor", Value::Null),
        ]))
    } else {
        let limit = ctx.flag("limit").cloned().unwrap_or(Value::Null);
        let cursor = ctx.flag("cursor").cloned().unwrap_or(Value::Null);
        let space = space_param(ctx).await?;
        let params = map_of(vec![
            ("folder_id", opt(folder_id_of(&resolved))),
            ("space", space),
            ("limit", limit),
            ("cursor", cursor),
        ]);
        let follow = ctx.flag_bool("all");
        let (mut items, next_cursor, _) = pages(ctx, "/drive/items", params, follow, "items").await?;
        items.sort_by_cached_key(|item| {
            (
                folders_first(item.get("type")),
                item.get("name").map(display_str).unwrap_or_default().to_lowercase(),
            )
        });
        Value::Object(map_of(vec![
            ("path", s(parent_path.clone())),
            ("folder", section(&resolved, "folder")),
            (
                "items",
                Value::Array(items.iter().map(|item| drive_item(item, &parent_path)).collect()),
            ),
            ("next_cursor", next_cursor),
        ]))
    };
    let long = ctx.flag_bool("long");
    ctx.out.result(&document, |out, data| render_ls(out, data, long));
    Ok(0)
}

fn render_ls(out: &mut Output, data: &Value, long: bool) {
    let items = list(data, "items");
    if items.is_empty() {
        let text = out.t.t_with("ls.empty", &[("path", text_of(data, "path"))]);
        out.line(&text);
    } else if long {
        let mut rows = Vec::new();
        for item in &items {
            let asset = item
                .get("asset")
                .filter(|value| truthy(value))
                .cloned()
                .unwrap_or_else(|| json!({}));
            let is_folder = item.get("type").and_then(Value::as_str) == Some("folder");
            let kind = if is_folder {
                Some(s("folder"))
            } else {
                asset.get("kind").cloned()
            };
            let name = item.get("name").map(display_str).unwrap_or_default();
            let state = asset
                .get("processing_state")
                .map_or_else(|| "None".to_owned(), display_str);
            rows.push(vec![
                kind_label_value(out, kind.as_ref()),
                format!("{name}{}", if is_folder { "/" } else { "" }),
                if is_folder {
                    String::new()
                } else {
                    size_text(out, asset.get("size_bytes"))
                },
                date_text(item.get("updated_at")),
                if is_folder {
                    String::new()
                } else {
                    out.t.t(&format!("state.{state}"))
                },
                format!("id:{}", text_of(item, "id")),
            ]);
        }
        let headers: Vec<String> = ["type", "name", "size", "modified", "state", "id"]
            .iter()
            .map(|name| out.t.t(&format!("col.{name}")))
            .collect();
        out.table(&headers, &rows, None);
    } else {
        for item in &items {
            let name = item.get("name").map(display_str).unwrap_or_default();
            let suffix = if item.get("type").and_then(Value::as_str) == Some("folder") {
                "/"
            } else {
                ""
            };
            out.line(&format!("{}{suffix}", safe_text(&name)));
        }
    }
    if data.get("next_cursor").is_some_and(truthy) {
        let text = out.t.t("ls.more");
        out.note(&text);
    }
}

// tree ----------------------------------------------------------------------------------------

pub async fn tree(ctx: &mut Context) -> Result<i32, CliError> {
    let path = ctx
        .flag_str("path")
        .filter(|path| !path.is_empty())
        .unwrap_or_else(|| "/".to_owned());
    let reference = parse_ref(&path)?;
    let space = space_param(ctx).await?;
    let params = map_of(vec![
        ("path", s(reference.text)),
        ("space", space),
        ("depth", ctx.flag("depth").cloned().unwrap_or(Value::Null)),
        ("include_assets", ctx.flag("files").cloned().unwrap_or(Value::Null)),
        ("max_nodes", ctx.flag("max_nodes").cloned().unwrap_or(Value::Null)),
    ]);
    let data = ctx.api().await?.get("/drive/tree", Some(Value::Object(params))).await?;
    ctx.out.result(&data, render_tree);
    Ok(0)
}

fn render_tree(out: &mut Output, data: &Value) {
    let root = data
        .get("root")
        .filter(|value| truthy(value))
        .cloned()
        .unwrap_or_else(|| json!({}));
    out.line(
        &root
            .get("path")
            .filter(|value| truthy(value))
            .map_or_else(|| "/".to_owned(), display_str),
    );
    render_children(out, &list(&root, "children"), "");
    let (folders, files) = count(&root);
    out.line("");
    let text = out.t.t_with(
        "tree.summary",
        &[("folders", folders.to_string()), ("files", files.to_string())],
    );
    out.line(&text);
    if data.get("truncated").is_some_and(truthy) {
        let text = out.t.t("tree.truncated");
        out.note(&text);
    }
}

fn render_children(out: &mut Output, children: &[Value], prefix: &str) {
    for (index, node) in children.iter().enumerate() {
        let last = index + 1 == children.len();
        let branch = if last { "└── " } else { "├── " };
        let is_folder = node.get("kind").and_then(Value::as_str) == Some("folder");
        let mut label = safe_text(&node.get("name").map(display_str).unwrap_or_default());
        if is_folder {
            label.push('/');
        }
        let size = node
            .get("size_bytes")
            .filter(|value| !value.is_boolean() && value.as_i64().is_some());
        if !is_folder {
            if let Some(size) = size {
                label.push_str(&format!("  ({})", size_text(out, Some(size))));
            }
        }
        if node.get("has_more").is_some_and(truthy) {
            label.push_str("  …");
        }
        out.line(&format!("{prefix}{branch}{label}"));
        let next = format!("{prefix}{}", if last { "    " } else { "│   " });
        render_children(out, &list(node, "children"), &next);
    }
}

fn count(node: &Value) -> (i64, i64) {
    let mut folders = 0;
    let mut files = 0;
    for child in list(node, "children") {
        if child.get("kind").and_then(Value::as_str) == Some("folder") {
            folders += 1;
            let (sub_folders, sub_files) = count(&child);
            folders += sub_folders;
            files += sub_files;
        } else {
            files += 1;
        }
    }
    (folders, files)
}

// stat ----------------------------------------------------------------------------------------

pub async fn stat(ctx: &mut Context) -> Result<i32, CliError> {
    let inputs = ctx.flag_list("paths");
    let mut results: Vec<BatchResult> = Vec::new();
    for value in inputs {
        let outcome = resolve(ctx, &value).await;
        results.push((value, outcome));
    }
    run_batch(ctx, results, render_stat, None)
}

/// Who added an item of a shared space, once this device knows the name.
fn added_by(out: &Output, item: &Value) -> Option<(String, Option<String>)> {
    let name = get_truthy(get_truthy(item, "added_by")?, "name")?;
    Some((out.t.t("col.added_by"), Some(safe_text(&display_str(name)))))
}

fn render_stat(out: &mut Output, item: &Value) {
    let kind = item.get("kind").and_then(Value::as_str);
    let mut pairs: Vec<(String, Option<String>)> = vec![
        (out.t.t("col.path"), field(item.get("path"))),
        (out.t.t("col.type"), Some(kind_label_value(out, item.get("kind")))),
    ];
    if kind == Some("folder") {
        if let Some(folder) = get_truthy(item, "folder") {
            pairs.push(("id".to_owned(), Some(format!("id:{}", text_of(folder, "id")))));
            pairs.push((out.t.t("col.created"), Some(date_text(folder.get("created_at")))));
            pairs.push((out.t.t("col.modified"), Some(date_text(folder.get("updated_at")))));
            pairs.extend(added_by(out, folder));
        }
    } else if kind == Some("asset") {
        if let Some(asset) = get_truthy(item, "asset") {
            let state = asset
                .get("processing_state")
                .map_or_else(|| "None".to_owned(), display_str);
            let favorite = if asset.get("favorite").is_some_and(truthy) {
                out.t.t("yes")
            } else {
                out.t.t("no")
            };
            pairs.push(("id".to_owned(), Some(format!("id:{}", text_of(asset, "id")))));
            pairs.push((out.t.t("col.kind"), Some(kind_label_value(out, asset.get("kind")))));
            pairs.push(("MIME".to_owned(), field(asset.get("mime_type"))));
            pairs.push((out.t.t("col.size"), Some(size_text(out, asset.get("size_bytes")))));
            pairs.push(("SHA-256".to_owned(), field(asset.get("sha256"))));
            pairs.push((out.t.t("col.state"), Some(out.t.t(&format!("state.{state}")))));
            pairs.push((out.t.t("col.favorite"), Some(favorite)));
            pairs.push((out.t.t("col.taken"), Some(date_text(asset.get("taken_at")))));
            pairs.push((out.t.t("col.created"), Some(date_text(asset.get("created_at")))));
            pairs.push((out.t.t("col.modified"), Some(date_text(asset.get("updated_at")))));
            pairs.extend(added_by(out, asset));
        }
    }
    out.fields(&pairs);
    out.line("");
}

// mkdir ---------------------------------------------------------------------------------------

async fn make_folder(ctx: &mut Context, value: &str, parents: bool) -> Result<Map<String, Value>, CliError> {
    let reference = parse_ref(value)?;
    if reference.item_id.is_some() || reference.is_root() {
        return Err(usage("mkdir needs a folder path", map_of(vec![("path", s(value))])));
    }
    if parents {
        let body = with_space_id(ctx, json!({ "path": reference.canonical() })).await?;
        let data = ctx.api().await?.post("/drive/folders/ensure", Some(body)).await?;
        let folder = data
            .get("folder")
            .filter(|value| truthy(value))
            .cloned()
            .unwrap_or_else(|| json!({}));
        return Ok(map_of(vec![
            ("id", folder.get("id").cloned().unwrap_or(Value::Null)),
            ("path", data.get("path").cloned().unwrap_or(Value::Null)),
            ("folder", folder.clone()),
            ("created", Value::Bool(data.get("created").is_some_and(truthy))),
        ]));
    }
    match resolve_ref(ctx, &reference).await {
        Ok(existing) => {
            return Err(CliError::new(
                "path_exists",
                "The path already exists",
                map_of(vec![
                    ("path", section(&existing, "path")),
                    ("id", opt(item_id(&existing))),
                ]),
                None,
            ));
        }
        Err(error) if error.code == "path_not_found" => {}
        Err(error) => return Err(error),
    }
    let parent_ref = reference.parent()?;
    let parent = match resolve_folder_ref(ctx, &parent_ref).await {
        Ok(parent) => parent,
        Err(mut error) => {
            if error.code == "path_not_found" && !error.details.contains_key("hint") {
                error.details.insert("hint".to_owned(), s("bento mkdir -p"));
            }
            return Err(error);
        }
    };
    let name = reference.name();
    let body = with_space_id(ctx, json!({ "name": name, "parent_id": folder_id_of(&parent) })).await?;
    let folder = ctx.api().await?.post("/drive/folders", Some(body)).await?;
    let parent_path = parent
        .get("path")
        .filter(|value| truthy(value))
        .map_or_else(|| "/".to_owned(), display_str);
    Ok(map_of(vec![
        ("id", folder.get("id").cloned().unwrap_or(Value::Null)),
        ("path", s(join_path(&parent_path, &name))),
        ("folder", folder),
        ("created", Value::Bool(true)),
    ]))
}

pub async fn mkdir(ctx: &mut Context) -> Result<i32, CliError> {
    let parents = ctx.flag_bool("parents");
    let inputs = ctx.flag_list("paths");
    let mut results: Vec<BatchResult> = Vec::new();
    for value in inputs {
        let outcome = make_folder(ctx, &value, parents).await;
        results.push((value, outcome));
    }
    run_batch(ctx, results, render_mkdir, None)
}

fn render_mkdir(out: &mut Output, item: &Value) {
    let key = if item.get("created").is_some_and(truthy) {
        "mkdir.created"
    } else {
        "mkdir.exists"
    };
    let text = out.t.t_with(key, &[("path", text_of(item, "path"))]);
    out.line(&text);
}

// mv / rename ---------------------------------------------------------------------------------

fn nested_id(resolved: &Map<String, Value>, key: &str) -> String {
    resolved
        .get(key)
        .map_or_else(|| "None".to_owned(), |section| text_of(section, "id"))
}

async fn move_item(
    ctx: &mut Context,
    resolved: &Map<String, Value>,
    folder_id: Option<&str>,
    new_name: Option<&str>,
) -> Result<Map<String, Value>, CliError> {
    let kind = resolved.get("kind").and_then(Value::as_str);
    let client = ctx.api().await?;
    match kind {
        Some("folder") => {
            let mut body = map_of(vec![("parent_id", opt(folder_id.map(ToOwned::to_owned)))]);
            if let Some(name) = new_name.filter(|name| !name.is_empty()) {
                body.insert("name".to_owned(), s(name));
            }
            let path = format!("/drive/folders/{}", nested_id(resolved, "folder"));
            Ok(obj(client.patch(&path, Some(Value::Object(body))).await?))
        }
        Some("asset") => {
            let asset_id = nested_id(resolved, "asset");
            let body = json!({ "folder_id": folder_id });
            let mut moved = client
                .post(&format!("/drive/items/{asset_id}/move"), Some(body))
                .await?;
            if let Some(name) = new_name.filter(|name| !name.is_empty()) {
                moved = client
                    .patch(&format!("/drive/items/{asset_id}"), Some(json!({ "name": name })))
                    .await?;
            }
            Ok(obj(moved))
        }
        _ => Err(usage("The root folder cannot be moved", Map::new())),
    }
}

async fn rename_item(
    ctx: &mut Context,
    resolved: &Map<String, Value>,
    new_name: &str,
) -> Result<Map<String, Value>, CliError> {
    let kind = resolved.get("kind").and_then(Value::as_str);
    let client = ctx.api().await?;
    let body = Some(json!({ "name": new_name }));
    match kind {
        Some("folder") => Ok(obj(client
            .patch(&format!("/drive/folders/{}", nested_id(resolved, "folder")), body)
            .await?)),
        Some("asset") => Ok(obj(client
            .patch(&format!("/drive/items/{}", nested_id(resolved, "asset")), body)
            .await?)),
        _ => Err(usage("The root folder cannot be renamed", Map::new())),
    }
}

fn check_name(name: &str) -> Result<String, CliError> {
    let clean = name.trim();
    if clean.is_empty() || clean.contains('/') || clean == "." || clean == ".." {
        return Err(usage("Invalid name", map_of(vec![("name", s(name))])));
    }
    Ok(clean.to_owned())
}

async fn move_one(
    ctx: &mut Context,
    value: &str,
    target_folder: Option<&str>,
    target_path: &str,
    new_name: Option<&str>,
) -> Result<Map<String, Value>, CliError> {
    let source = resolve(ctx, value).await?;
    let before = section(&source, "path");
    move_item(ctx, &source, target_folder, new_name).await?;
    let name = match new_name.filter(|name| !name.is_empty()) {
        Some(name) => name.to_owned(),
        None if source.get("kind").and_then(Value::as_str) == Some("folder") => source
            .get("folder")
            .map_or_else(|| "None".to_owned(), |folder| text_of(folder, "name")),
        None => source
            .get("asset")
            .map_or_else(|| "None".to_owned(), |asset| text_of(asset, "filename")),
    };
    Ok(map_of(vec![
        ("id", opt(item_id(&source))),
        ("kind", section(&source, "kind")),
        ("from", before),
        ("path", s(join_path(target_path, &name))),
        ("status", s("moved")),
    ]))
}

pub async fn mv(ctx: &mut Context) -> Result<i32, CliError> {
    let sources = ctx.flag_list("sources");
    let destination_text = ctx.flag_str("destination").unwrap_or_default();
    let destination_ref = parse_ref(&destination_text)?;
    let mut new_name: Option<String> = None;
    let destination = match resolve_folder_ref(ctx, &destination_ref).await {
        Ok(destination) => destination,
        Err(error) => {
            if error.code != "path_not_found"
                || sources.len() != 1
                || destination_ref.item_id.is_some()
                || destination_ref.must_be_folder
            {
                return Err(error);
            }
            new_name = Some(check_name(&destination_ref.name())?);
            let parent = destination_ref.parent()?;
            resolve_folder_ref(ctx, &parent).await?
        }
    };
    let target_folder = folder_id_of(&destination);
    let target_path = destination
        .get("path")
        .filter(|value| truthy(value))
        .map_or_else(|| "/".to_owned(), display_str);
    let mut results: Vec<BatchResult> = Vec::new();
    for value in sources {
        let outcome = move_one(ctx, &value, target_folder.as_deref(), &target_path, new_name.as_deref()).await;
        results.push((value, outcome));
    }
    run_batch(ctx, results, render_moved, None)
}

fn render_moved(out: &mut Output, item: &Value) {
    let text = out.t.t_with(
        "mv.done",
        &[("source", text_of(item, "from")), ("target", text_of(item, "path"))],
    );
    out.line(&text);
}

pub async fn rename(ctx: &mut Context) -> Result<i32, CliError> {
    let new_name = check_name(&ctx.flag_str("new_name").unwrap_or_default())?;
    let path = ctx.flag_str("path").unwrap_or_default();
    let source = resolve(ctx, &path).await?;
    let before = source
        .get("path")
        .filter(|value| truthy(value))
        .map_or_else(|| "/".to_owned(), display_str);
    rename_item(ctx, &source, &new_name).await?;
    let parent = match before.rsplit_once('/') {
        Some((head, _)) if !head.is_empty() => head.to_owned(),
        _ => "/".to_owned(),
    };
    let item = Value::Object(map_of(vec![
        ("id", opt(item_id(&source))),
        ("kind", section(&source, "kind")),
        ("from", s(before)),
        ("path", s(join_path(&parent, &new_name))),
        ("status", s("renamed")),
    ]));
    ctx.out.result(&item, render_moved);
    Ok(0)
}

// rm ------------------------------------------------------------------------------------------

async fn remove_one(ctx: &mut Context, value: &str, recursive: bool) -> Result<Map<String, Value>, CliError> {
    let resolved = resolve(ctx, value).await?;
    match resolved.get("kind").and_then(Value::as_str) {
        Some("root") => return Err(usage("The root folder cannot be removed", Map::new())),
        Some("folder") => {
            if !recursive {
                return Err(usage(
                    "This is a folder: use rm -r",
                    map_of(vec![("path", section(&resolved, "path"))]),
                ));
            }
            let path = format!("/drive/folders/{}", nested_id(&resolved, "folder"));
            ctx.api().await?.delete(&path, None).await?;
        }
        _ => {
            let path = format!("/assets/{}", nested_id(&resolved, "asset"));
            ctx.api().await?.delete(&path, None).await?;
        }
    }
    Ok(merged(
        resolved_summary(&resolved),
        map_of(vec![("status", s("trashed"))]),
    ))
}

pub async fn rm(ctx: &mut Context) -> Result<i32, CliError> {
    let recursive = ctx.flag_bool("recursive");
    let inputs = ctx.flag_list("paths");
    let mut results: Vec<BatchResult> = Vec::new();
    for value in inputs {
        let outcome = remove_one(ctx, &value, recursive).await;
        results.push((value, outcome));
    }
    let code = run_batch(
        ctx,
        results,
        |out, item| {
            let text = out.t.t_with("rm.done", &[("path", text_of(item, "path"))]);
            out.line(&text);
        },
        Some(map_of(vec![("undo", s("bento trash restore ID"))])),
    )?;
    let note = ctx.t.t("rm.undo");
    ctx.out.note(&note);
    Ok(code)
}

// open ----------------------------------------------------------------------------------------

pub async fn open_item(ctx: &mut Context) -> Result<i32, CliError> {
    let path = ctx.flag_str("path").unwrap_or_default();
    let resolved = resolve(ctx, &path).await?;
    let base = ctx.api().await?.base_url.clone();
    let mut document = resolved_summary(&resolved);
    if resolved.get("kind").and_then(Value::as_str) == Some("asset") {
        let asset_id = nested_id(&resolved, "asset");
        document.insert(
            "content_url".to_owned(),
            s(format!("{base}/api/assets/{asset_id}/content")),
        );
        document.insert(
            "download_url".to_owned(),
            s(format!("{base}/api/assets/{asset_id}/download")),
        );
    }
    let has_token = ctx.target().await?.token.is_some_and(|token| !token.is_empty());
    document.insert("auth".to_owned(), s(if has_token { "bearer" } else { "none" }));
    let document = Value::Object(document);
    ctx.out.result(&document, |out, data| {
        let text = get_truthy(data, "content_url")
            .or_else(|| data.get("path"))
            .map_or_else(|| "None".to_owned(), display_str);
        out.line(&text);
    });
    Ok(0)
}

// Catalog -------------------------------------------------------------------------------------

const PATH_HELP: (&str, &str) = ("Bento path (/A/B) or id:<id>", "Ruta de Bento (/A/B) o id:<id>");

fn path_arg(options: ArgOptions) -> Arg {
    arg(&["path"], PATH_HELP.0, PATH_HELP.1, options)
}

fn paths_arg() -> Arg {
    arg(
        &["paths"],
        PATH_HELP.0,
        PATH_HELP.1,
        ArgOptions {
            nargs: Some("+"),
            metavar: Some("PATH"),
            ..Default::default()
        },
    )
}

fn store_true() -> ArgOptions {
    ArgOptions {
        action: Some("store_true"),
        ..Default::default()
    }
}

fn command(path: &'static str, en: &'static str, es: &'static str, args: Vec<Arg>, output: &'static str) -> Command {
    Command {
        path: vec![path],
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
        command(
            "ls",
            "List a folder (folders first)",
            "Lista una carpeta (carpetas primero)",
            vec![
                path_arg(ArgOptions {
                    nargs: Some("?"),
                    ..Default::default()
                }),
                arg(
                    &["-l", "--long"],
                    "Show size, type, dates and indexing state",
                    "Muestra tamaño, tipo, fechas y estado",
                    store_true(),
                ),
                arg(
                    &["--limit"],
                    "Page size (1-200)",
                    "Tamaño de página (1-200)",
                    ArgOptions {
                        type_: Some("int"),
                        default: Some(json!(100)),
                        ..Default::default()
                    },
                ),
                arg(
                    &["--cursor"],
                    "Continue from a next_cursor",
                    "Continúa desde un next_cursor",
                    ArgOptions::default(),
                ),
                arg(
                    &["--all"],
                    "Follow cursors and list everything",
                    "Sigue los cursores y lista todo",
                    store_true(),
                ),
            ],
            "DriveListing",
        ),
        command(
            "tree",
            "Nested view of a folder (server-side, bounded)",
            "Vista en árbol de una carpeta (limitada)",
            vec![
                path_arg(ArgOptions {
                    nargs: Some("?"),
                    ..Default::default()
                }),
                arg(
                    &["--depth"],
                    "Levels (1-20, default 3)",
                    "Niveles (1-20, por defecto 3)",
                    ArgOptions {
                        type_: Some("int"),
                        default: Some(json!(3)),
                        ..Default::default()
                    },
                ),
                arg(
                    &["--no-files"],
                    "Only folders",
                    "Solo carpetas",
                    ArgOptions {
                        action: Some("store_false"),
                        dest: Some("files"),
                        ..Default::default()
                    },
                ),
                arg(
                    &["--max-nodes"],
                    "Maximum nodes (default 2000)",
                    "Máximo de nodos (por defecto 2000)",
                    ArgOptions {
                        type_: Some("int"),
                        default: Some(json!(2000)),
                        ..Default::default()
                    },
                ),
            ],
            "DriveTree",
        ),
        command(
            "stat",
            "Full metadata of folders/files",
            "Metadatos completos de carpetas/archivos",
            vec![paths_arg()],
            "ResolvedItems",
        ),
        command(
            "mkdir",
            "Create folders (-p: parents too, reuse existing)",
            "Crea carpetas (-p: también las intermedias, reutiliza existentes)",
            vec![
                arg(
                    &["-p", "--parents"],
                    "Create missing parents; succeed if it exists",
                    "Crea las intermedias; no falla si existe",
                    store_true(),
                ),
                arg(
                    &["paths"],
                    "Folder path",
                    "Ruta de la carpeta",
                    ArgOptions {
                        nargs: Some("+"),
                        metavar: Some("PATH"),
                        ..Default::default()
                    },
                ),
            ],
            "MkdirResult",
        ),
        command(
            "mv",
            "Move files/folders into DEST (or move+rename one item)",
            "Mueve archivos/carpetas a DEST (o mueve y renombra uno)",
            vec![
                arg(
                    &["sources"],
                    "Items to move",
                    "Elementos a mover",
                    ArgOptions {
                        nargs: Some("+"),
                        metavar: Some("SRC"),
                        ..Default::default()
                    },
                ),
                arg(
                    &["destination"],
                    "Destination folder",
                    "Carpeta de destino",
                    ArgOptions {
                        metavar: Some("DEST"),
                        ..Default::default()
                    },
                ),
            ],
            "MoveResult",
        ),
        command(
            "rename",
            "Rename a file or folder",
            "Renombra un archivo o carpeta",
            vec![
                path_arg(ArgOptions::default()),
                arg(
                    &["new_name"],
                    "New name (no '/')",
                    "Nombre nuevo (sin '/')",
                    ArgOptions {
                        metavar: Some("NEW_NAME"),
                        ..Default::default()
                    },
                ),
            ],
            "MoveItem",
        ),
        command(
            "rm",
            "Move to trash (undo with `bento trash restore`)",
            "Mueve a la papelera (deshacer con `bento trash restore`)",
            vec![
                arg(
                    &["-r", "--recursive"],
                    "Allow folders",
                    "Permite carpetas",
                    store_true(),
                ),
                paths_arg(),
            ],
            "RemoveResult",
        ),
        command(
            "open",
            "Print the local content URL of an item",
            "Muestra la URL local del contenido de un elemento",
            vec![path_arg(ArgOptions::default())],
            "OpenTarget",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::test_support::{FakeApi, error_response};

    fn folder(id: &str, name: &str) -> Value {
        json!({"id": id, "name": name, "parent_id": null,
               "created_at": "2024-01-01T00:00:00+00:00", "updated_at": "2024-01-01T00:00:00+00:00"})
    }

    fn asset(id: &str, name: &str) -> Value {
        json!({"id": id, "kind": "document", "mode": "x", "folder_id": "folder_1", "filename": name,
               "mime_type": "text/plain", "size_bytes": 1, "sha256": "0".repeat(64), "favorite": false,
               "processing_state": "indexed", "created_at": "2024-01-01T00:00:00+00:00",
               "updated_at": "2024-01-01T00:00:00+00:00", "duplicate": false})
    }

    #[test]
    fn names_are_checked() {
        assert_eq!(check_name("  ok  ").unwrap(), "ok");
        for bad in ["", "  ", "a/b", ".", ".."] {
            assert_eq!(check_name(bad).unwrap_err().exit_code, 2, "{bad:?}");
        }
    }

    #[test]
    fn tree_counts_nested_nodes() {
        let root = json!({"children": [
            {"kind": "folder", "children": [{"kind": "asset"}, {"kind": "folder", "children": []}]},
            {"kind": "asset"}
        ]});
        assert_eq!(count(&root), (2, 2));
    }

    #[test]
    fn folders_sort_first() {
        assert_eq!(folders_first(Some(&json!("folder"))), 0);
        assert_eq!(folders_first(Some(&json!("asset"))), 1);
        assert_eq!(folders_first(None), 2);
    }

    #[tokio::test]
    async fn ls_lists_folders_first_and_adds_paths() {
        let api = FakeApi::start().await;
        api.on("GET", "/drive/resolve", vec![json!({"kind": "folder", "path": "/Fotos", "folder": folder("folder_1", "Fotos"), "asset": null, "breadcrumbs": []}).into()]);
        api.on(
            "GET",
            "/drive/items",
            vec![
                json!({"items": [
                {"type": "asset", "id": "a1", "name": "b.txt", "updated_at": null, "asset": asset("a1", "b.txt")},
                {"type": "folder", "id": "f2", "name": "Zeta", "updated_at": null, "folder": folder("f2", "Zeta")},
                {"type": "asset", "id": "a2", "name": "A.txt", "updated_at": null, "asset": asset("a2", "A.txt")}
            ], "next_cursor": null})
                .into(),
            ],
        );
        let result = api.cli(&["ls", "/Fotos", "--json"], "").await;
        assert_eq!(result.code, 0, "{}", result.stderr);
        let names: Vec<Value> = result.json()["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["name"].clone())
            .collect();
        assert_eq!(names, vec![json!("Zeta"), json!("A.txt"), json!("b.txt")]);
        assert_eq!(result.json()["items"][0]["path"], json!("/Fotos/Zeta"));
        assert_eq!(
            api.calls("GET", "/drive/items")[0].param("folder_id").as_deref(),
            Some("folder_1")
        );
        assert_eq!(
            api.calls("GET", "/drive/items")[0].param("limit").as_deref(),
            Some("100")
        );
    }

    #[tokio::test]
    async fn mkdir_parents_uses_ensure() {
        let api = FakeApi::start().await;
        api.on(
            "POST",
            "/drive/folders/ensure",
            vec![json!({"path": "/A/B", "folder": folder("f9", "B"), "created": true}).into()],
        );
        let result = api.cli(&["mkdir", "-p", "/A/B", "--json"], "").await;
        assert_eq!(result.code, 0, "{}", result.stderr);
        assert_eq!(result.json()["items"][0]["created"], json!(true));
        assert_eq!(
            api.calls("POST", "/drive/folders/ensure")[0].json(),
            json!({"path": "/A/B"})
        );
    }

    #[tokio::test]
    async fn mkdir_without_parent_hints_dash_p() {
        let api = FakeApi::start().await;
        api.on(
            "GET",
            "/drive/resolve",
            vec![error_response(404, "path_not_found", json!({"path": "/A"}))],
        );
        let result = api.cli(&["mkdir", "/A/B", "--json"], "").await;
        assert_eq!(result.code, 3);
        assert_eq!(result.error()["details"]["hint"], json!("bento mkdir -p"));
    }

    #[tokio::test]
    async fn rm_needs_recursive_for_folders_and_reports_partial() {
        let api = FakeApi::start().await;
        api.on(
            "GET",
            "/drive/resolve",
            vec![FakeApi::func(|request| match request.param("path").as_deref() {
                Some("/Docs") => {
                    json!({"kind": "folder", "path": "/Docs", "folder": folder("f1", "Docs"), "asset": null}).into()
                }
                _ => json!({"kind": "asset", "path": "/a.txt", "folder": null, "asset": asset("a1", "a.txt")}).into(),
            })],
        );
        api.on("DELETE", "/assets/a1", vec![json!({}).into()]);
        let result = api.cli(&["rm", "/Docs", "/a.txt", "--json"], "").await;
        assert_eq!(result.code, 7, "{}", result.stderr);
        let document = result.json();
        assert_eq!(document["failed"], json!(1));
        assert_eq!(document["undo"], json!("bento trash restore ID"));
        assert_eq!(document["items"][0]["status"], json!("failed"));
        assert_eq!(document["items"][1]["status"], json!("trashed"));
        assert!(api.calls("DELETE", "/drive/folders/f1").is_empty());
    }

    #[tokio::test]
    async fn open_prints_content_urls() {
        let api = FakeApi::start().await;
        api.on(
            "GET",
            "/drive/resolve",
            vec![json!({"kind": "asset", "path": "/a.txt", "folder": null, "asset": asset("a1", "a.txt")}).into()],
        );
        let result = api.cli(&["open", "/a.txt", "--json"], "").await;
        assert_eq!(result.code, 0, "{}", result.stderr);
        assert_eq!(
            result.json()["content_url"],
            json!(format!("{}/api/assets/a1/content", api.url))
        );
        assert_eq!(result.json()["auth"], json!("none"));
    }

    #[tokio::test]
    async fn unreachable_api_is_exit_5() {
        let api = FakeApi::start().await;
        let result = api
            .cli_env(&["ls", "--json"], "", &[("BENTO_API_URL", "http://127.0.0.1:9")])
            .await;
        assert_eq!(result.code, 5);
        assert_eq!(result.error()["code"], json!("bento_unreachable"));
    }
}

//! Timeline, albums, favorites.

use serde_json::{Map, Value, json};

use crate::catalog::{ArgOptions, Command, arg};
use crate::commands::common::{BatchResult, date_text, iterate, obj, pages, paths_for, resolve, run_batch, truthy};
use crate::commands::space_scope::{require_in_space, space_param, with_space_id};
use crate::context::Context;
use crate::errors::{CliError, usage};
use crate::output::Output;

/// Display text of a value; a missing key reads as `None`.
fn display_str(value: Option<&Value>) -> String {
    value.map_or_else(|| "None".to_string(), crate::i18n::display_str)
}

fn array_of(value: Option<&Value>) -> Vec<Value> {
    value.and_then(Value::as_array).cloned().unwrap_or_default()
}

/// The resolved item must be a file: `{asset, path}`.
async fn asset(ctx: &mut Context, value: &str) -> Result<Map<String, Value>, CliError> {
    let resolved = resolve(ctx, value).await?;
    if resolved.get("kind").and_then(Value::as_str) != Some("asset") {
        let mut details = Map::new();
        details.insert("path".into(), resolved.get("path").cloned().unwrap_or(Value::Null));
        return Err(usage("This command needs a file, not a folder", details));
    }
    let mut target = Map::new();
    target.insert("asset".into(), resolved.get("asset").cloned().unwrap_or(Value::Null));
    target.insert("path".into(), resolved.get("path").cloned().unwrap_or(Value::Null));
    Ok(target)
}

fn asset_id_of(target: &Map<String, Value>) -> String {
    display_str(target.get("asset").and_then(|asset| asset.get("id")))
}

pub async fn timeline(ctx: &mut Context) -> Result<i32, CliError> {
    let limit = ctx.flag_i64("limit").unwrap_or(50);
    let mut params = Map::new();
    params.insert("limit".into(), json!(limit));
    params.insert("space".into(), space_param(ctx).await?);
    let (groups, next_cursor, _) = pages(ctx, "/photos/timeline", params, false, "groups").await?;
    let ids: Vec<String> = groups
        .iter()
        .flat_map(|group| array_of(group.get("assets")))
        .map(|asset| display_str(asset.get("id")))
        .collect();
    let known = if ids.is_empty() {
        Default::default()
    } else {
        paths_for(ctx, &ids).await?
    };
    let groups: Vec<Value> = groups
        .into_iter()
        .map(|group| {
            let assets: Vec<Value> = array_of(group.get("assets"))
                .into_iter()
                .map(|item| {
                    let path = known.get(&display_str(item.get("id"))).cloned();
                    let mut entry = obj(item);
                    entry.insert("path".into(), json!(path));
                    Value::Object(entry)
                })
                .collect();
            let mut entry = obj(group);
            entry.insert("assets".into(), Value::Array(assets));
            Value::Object(entry)
        })
        .collect();
    ctx.out
        .result(&json!({"groups": groups, "next_cursor": next_cursor}), render_timeline);
    Ok(0)
}

fn render_timeline(out: &mut Output, data: &Value) {
    let groups = array_of(data.get("groups"));
    if groups.is_empty() {
        let text = out.t.t("photos.empty");
        out.line(&text);
    }
    for group in groups {
        let assets = array_of(group.get("assets"));
        out.line(&format!("{}  ({})", display_str(group.get("date")), assets.len()));
        for item in assets {
            let star = if item.get("favorite").is_some_and(truthy) {
                "★ "
            } else {
                "  "
            };
            let name = match item.get("path") {
                Some(path) if truthy(path) => display_str(Some(path)),
                _ => display_str(item.get("filename")),
            };
            out.line(&format!("  {star}{name}"));
        }
    }
}

// Albums ------------------------------------------------------------------------------------------

/// Pure part of `find_album` for names: exactly one album with this title.
pub fn pick_album(albums: Vec<Value>, value: &str) -> Result<Map<String, Value>, CliError> {
    let matches: Vec<Value> = albums
        .into_iter()
        .filter(|album| album.get("title").and_then(Value::as_str) == Some(value))
        .collect();
    if matches.is_empty() {
        let mut details = Map::new();
        details.insert("album".into(), json!(value));
        return Err(CliError::new("album_not_found", "Album not found", details, None));
    }
    if matches.len() > 1 {
        let candidates: Vec<Value> = matches
            .iter()
            .map(|album| {
                json!({
                    "id": album.get("id").cloned().unwrap_or(Value::Null),
                    "kind": "album",
                    "path": album.get("title").cloned().unwrap_or(Value::Null),
                    "created_at": album.get("created_at").cloned().unwrap_or(Value::Null),
                })
            })
            .collect();
        let mut details = Map::new();
        details.insert("album".into(), json!(value));
        details.insert("candidates".into(), Value::Array(candidates));
        return Err(CliError::new(
            "album_ambiguous",
            "Several albums have this name; use id:",
            details,
            None,
        ));
    }
    Ok(obj(matches.into_iter().next().unwrap_or(Value::Null)))
}

pub async fn find_album(ctx: &mut Context, value: &str) -> Result<Map<String, Value>, CliError> {
    if let Some(id) = value.strip_prefix("id:") {
        let album = ctx.api().await?.get(&format!("/photos/albums/{id}"), None).await?;
        require_in_space(ctx, &album).await?;
        return Ok(obj(album));
    }
    let mut params = Map::new();
    params.insert("limit".into(), json!(200));
    params.insert("space".into(), space_param(ctx).await?);
    let albums = iterate(ctx, "/photos/albums", params, "items").await?;
    pick_album(albums, value)
}

pub async fn albums_ls(ctx: &mut Context) -> Result<i32, CliError> {
    let mut params = Map::new();
    params.insert("limit".into(), json!(200));
    params.insert("space".into(), space_param(ctx).await?);
    let items = iterate(ctx, "/photos/albums", params, "items").await?;
    ctx.out
        .result(&json!({"items": items}), |out: &mut Output, data: &Value| {
            let t = out.t;
            let rows: Vec<Vec<String>> = array_of(data.get("items"))
                .iter()
                .map(|album| {
                    vec![
                        display_str(album.get("title")),
                        array_of(album.get("asset_ids")).len().to_string(),
                        date_text(album.get("updated_at")),
                        format!("id:{}", display_str(album.get("id"))),
                    ]
                })
                .collect();
            out.table(
                &[t.t("col.name"), t.t("col.items"), t.t("col.modified"), t.t("col.id")],
                &rows,
                Some(&t.t("albums.empty")),
            );
        });
    Ok(0)
}

pub async fn albums_create(ctx: &mut Context) -> Result<i32, CliError> {
    let title = ctx.flag_str("name").unwrap_or_default().trim().to_string();
    if title.is_empty() {
        return Err(usage("Album name is required", Map::new()));
    }
    let body = with_space_id(ctx, json!({"title": title})).await?;
    let album = ctx.api().await?.post("/photos/albums", Some(body)).await?;
    ctx.out.result(&album, |out: &mut Output, data: &Value| {
        let text = out.t.t_with(
            "albums.created",
            &[
                ("name", display_str(data.get("title"))),
                ("id", display_str(data.get("id"))),
            ],
        );
        out.line(&text);
    });
    Ok(0)
}

pub async fn albums_show(ctx: &mut Context) -> Result<i32, CliError> {
    let value = ctx.flag_str("album").unwrap_or_default();
    let album = find_album(ctx, &value).await?;
    let ids: Vec<String> = array_of(album.get("asset_ids"))
        .iter()
        .map(|id| display_str(Some(id)))
        .collect();
    let known = if ids.is_empty() {
        Default::default()
    } else {
        paths_for(ctx, &ids).await?
    };
    let items: Vec<Value> = ids
        .iter()
        .map(|asset_id| json!({"id": asset_id, "path": known.get(asset_id)}))
        .collect();
    let mut document = album;
    document.insert("items".into(), Value::Array(items));
    ctx.out
        .result(&Value::Object(document), |out: &mut Output, data: &Value| {
            let items = array_of(data.get("items"));
            out.line(&format!(
                "{}  (id:{}, {})",
                display_str(data.get("title")),
                display_str(data.get("id")),
                items.len()
            ));
            for item in items {
                let shown = match item.get("path") {
                    Some(path) if truthy(path) => display_str(Some(path)),
                    _ => format!("id:{}", display_str(item.get("id"))),
                };
                out.line(&format!("  {shown}"));
            }
        });
    Ok(0)
}

async fn change_membership(
    ctx: &mut Context,
    album_id: &str,
    value: &str,
    add: bool,
) -> Result<Map<String, Value>, CliError> {
    let target = asset(ctx, value).await?;
    let asset_id = asset_id_of(&target);
    let api = ctx.api().await?;
    if add {
        api.post(
            &format!("/photos/albums/{album_id}/items"),
            Some(json!({"asset_id": asset_id})),
        )
        .await?;
    } else {
        api.delete(&format!("/photos/albums/{album_id}/items/{asset_id}"), None)
            .await?;
    }
    Ok(obj(json!({
        "id": asset_id,
        "path": target.get("path").cloned().unwrap_or(Value::Null),
        "album_id": album_id,
        "status": if add { "added" } else { "removed" },
    })))
}

async fn album_membership(ctx: &mut Context, add: bool) -> Result<i32, CliError> {
    let value = ctx.flag_str("album").unwrap_or_default();
    let inputs = ctx.flag_list("paths");
    let album = find_album(ctx, &value).await?;
    let album_id = display_str(album.get("id"));
    let album_title = display_str(album.get("title"));
    let mut results: Vec<BatchResult> = Vec::new();
    for input in &inputs {
        let outcome = change_membership(ctx, &album_id, input, add).await;
        results.push((input.clone(), outcome));
    }
    let key = if add { "albums.added" } else { "albums.removed" };
    run_batch(
        ctx,
        results,
        move |out: &mut Output, item: &Value| {
            let text = out.t.t_with(
                key,
                &[("path", display_str(item.get("path"))), ("album", album_title.clone())],
            );
            out.line(&text);
        },
        None,
    )
}

pub async fn albums_add(ctx: &mut Context) -> Result<i32, CliError> {
    album_membership(ctx, true).await
}

pub async fn albums_remove(ctx: &mut Context) -> Result<i32, CliError> {
    album_membership(ctx, false).await
}

async fn set_favorite(ctx: &mut Context, text: &str, value: bool) -> Result<Map<String, Value>, CliError> {
    let target = asset(ctx, text).await?;
    let asset_id = asset_id_of(&target);
    let updated = ctx
        .api()
        .await?
        .post(
            &format!("/photos/{asset_id}/favorite"),
            Some(json!({"favorite": value})),
        )
        .await?;
    Ok(obj(json!({
        "id": updated.get("id").cloned().unwrap_or(Value::Null),
        "path": target.get("path").cloned().unwrap_or(Value::Null),
        "favorite": updated.get("favorite").cloned().unwrap_or(Value::Null),
        "asset": updated,
    })))
}

pub async fn favorite(ctx: &mut Context) -> Result<i32, CliError> {
    let value = !ctx.flag_bool("off");
    let inputs = ctx.flag_list("paths");
    let mut results: Vec<BatchResult> = Vec::new();
    for input in &inputs {
        let outcome = set_favorite(ctx, input, value).await;
        results.push((input.clone(), outcome));
    }
    let key = if value { "favorite.on" } else { "favorite.off" };
    run_batch(
        ctx,
        results,
        move |out: &mut Output, item: &Value| {
            let text = out.t.t_with(key, &[("path", display_str(item.get("path")))]);
            out.line(&text);
        },
        None,
    )
}

const ALBUM_HELP: (&str, &str) = ("Album name or id:<album_id>", "Nombre del álbum o id:<id>");

pub fn commands() -> Vec<Command> {
    let album = || {
        arg(
            &["album"],
            ALBUM_HELP.0,
            ALBUM_HELP.1,
            ArgOptions {
                metavar: Some("ALBUM"),
                ..Default::default()
            },
        )
    };
    let paths = || {
        arg(
            &["paths"],
            "Files",
            "Archivos",
            ArgOptions {
                nargs: Some("+"),
                metavar: Some("PATH"),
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
    let group = |path: &[&'static str], en: &'static str, es: &'static str, child: &'static str| Command {
        path: path.to_vec(),
        summary_en: en,
        summary_es: es,
        runnable: false,
        args: vec![],
        output: "Object",
        hidden: false,
        default_child: Some(child),
    };
    vec![
        group(
            &["photos"],
            "Photo and video timeline",
            "Línea de tiempo de fotos y videos",
            "timeline",
        ),
        command(
            &["photos", "timeline"],
            "Photo and video timeline grouped by date",
            "Fotos y videos agrupados por fecha",
            vec![arg(
                &["--limit"],
                "Photos per page",
                "Fotos por página",
                ArgOptions {
                    type_: Some("int"),
                    default: Some(json!(50)),
                    ..Default::default()
                },
            )],
            "PhotoTimeline",
        ),
        group(&["albums"], "Photo albums", "Álbumes de fotos", "ls"),
        command(
            &["albums", "ls"],
            "List albums",
            "Lista los álbumes",
            vec![],
            "AlbumList",
        ),
        command(
            &["albums", "create"],
            "Create an album",
            "Crea un álbum",
            vec![arg(
                &["name"],
                "Album name",
                "Nombre del álbum",
                ArgOptions {
                    metavar: Some("NAME"),
                    ..Default::default()
                },
            )],
            "Album",
        ),
        command(
            &["albums", "show"],
            "Show an album and its files",
            "Muestra un álbum y sus archivos",
            vec![album()],
            "AlbumDetail",
        ),
        command(
            &["albums", "add"],
            "Add files to an album",
            "Añade archivos a un álbum",
            vec![album(), paths()],
            "AlbumChange",
        ),
        command(
            &["albums", "remove"],
            "Remove files from an album (the files stay)",
            "Quita archivos de un álbum (los archivos se conservan)",
            vec![album(), paths()],
            "AlbumChange",
        ),
        command(
            &["favorite"],
            "Mark files as favorites (--off to unmark)",
            "Marca archivos como favoritos (--off para quitar)",
            vec![
                paths(),
                arg(
                    &["--off"],
                    "Remove the favorite mark",
                    "Quita la marca de favorito",
                    ArgOptions {
                        action: Some("store_true"),
                        ..Default::default()
                    },
                ),
            ],
            "FavoriteChange",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn albums() -> Vec<Value> {
        vec![
            json!({"id": "al1", "title": "Viaje", "created_at": "2026-01-01T00:00:00Z"}),
            json!({"id": "al2", "title": "Viaje", "created_at": "2026-02-01T00:00:00Z"}),
            json!({"id": "al3", "title": "Casa", "created_at": "2026-03-01T00:00:00Z"}),
        ]
    }

    #[test]
    fn album_by_unique_title() {
        let album = pick_album(albums(), "Casa").unwrap();
        assert_eq!(album.get("id"), Some(&json!("al3")));
    }

    #[test]
    fn ambiguous_album_lists_candidates() {
        let error = pick_album(albums(), "Viaje").unwrap_err();
        assert_eq!(error.code, "album_ambiguous");
        assert_eq!(error.exit_code, 4);
        let candidates = error.details.get("candidates").and_then(Value::as_array).unwrap();
        assert_eq!(
            candidates[1],
            json!({"id": "al2", "kind": "album", "path": "Viaje", "created_at": "2026-02-01T00:00:00Z"})
        );
    }

    #[test]
    fn missing_album_is_not_found() {
        let error = pick_album(albums(), "Nada").unwrap_err();
        assert_eq!(error.code, "album_not_found");
        assert_eq!(error.exit_code, 3);
    }

    #[test]
    fn groups_use_their_defaults() {
        let all = commands();
        let photos = all.iter().find(|command| command.path == vec!["photos"]).unwrap();
        assert_eq!(photos.default_child, Some("timeline"));
        let albums = all.iter().find(|command| command.path == vec!["albums"]).unwrap();
        assert_eq!(albums.default_child, Some("ls"));
    }
}

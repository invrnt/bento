//! Chats, share (unencrypted copy), import from chats.

use serde_json::{Map, Value, json};

use crate::catalog::{ArgOptions, Command, arg};
use crate::commands::common::obj;
use crate::commands::common::{date_text, resolve, size_text};
use crate::commands::space_scope::{note_destination, with_space_id};
use crate::context::Context;
use crate::errors::{CliError, confirmation_required, usage};
use crate::output::Output;

/// Maximum items gathered by `import list --all`.
pub const IMPORT_LIST_CAP: usize = 5000;

/// Display text of a value; a missing key reads as `None`.
fn display_str(value: Option<&Value>) -> String {
    value.map_or_else(|| "None".to_string(), crate::i18n::display_str)
}

fn items_of(value: &Value) -> Vec<Value> {
    value
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

pub async fn chats(ctx: &mut Context) -> Result<i32, CliError> {
    let query = ctx.flag_str("query");
    let limit = ctx.flag_i64("limit").unwrap_or(30);
    let data = ctx
        .api()
        .await?
        .get("/telegram/chats", Some(json!({"query": query, "limit": limit})))
        .await?;
    ctx.out.result(&data, |out: &mut Output, doc: &Value| {
        let t = out.t;
        let rows: Vec<Vec<String>> = items_of(doc)
            .iter()
            .map(|chat| {
                vec![
                    display_str(chat.get("id")),
                    display_str(chat.get("kind")),
                    display_str(chat.get("title")),
                ]
            })
            .collect();
        out.table(
            &[t.t("col.id"), t.t("col.kind"), t.t("col.name")],
            &rows,
            Some(&t.t("telegram.no_chats")),
        );
    });
    Ok(0)
}

pub async fn share(ctx: &mut Context) -> Result<i32, CliError> {
    let t = ctx.t;
    let path = ctx.flag_str("path").unwrap_or_default();
    let chat = ctx.flag_i64("chat");
    let caption = ctx.flag_str("caption");
    let resolved = resolve(ctx, &path).await?;
    if resolved.get("kind").and_then(Value::as_str) != Some("asset") {
        let mut details = Map::new();
        details.insert("path".into(), resolved.get("path").cloned().unwrap_or(Value::Null));
        return Err(usage("share needs a file", details));
    }
    let resolved_path = resolved.get("path").cloned().unwrap_or(Value::Null);
    // Sharing sends an unencrypted copy: always explicit.
    if !ctx.yes() {
        if !ctx.out.interactive() || ctx.out.json_mode {
            return Err(confirmation_required("share"));
        }
        ctx.out.note(&t.t("share.warning"));
        let question = t.t_with(
            "share.confirm",
            &[
                ("path", display_str(Some(&resolved_path))),
                ("chat", chat.map(|id| id.to_string()).unwrap_or("None".into())),
            ],
        );
        if !ctx.out.confirm(&question, false)? {
            let mut details = Map::new();
            details.insert("command".into(), json!("share"));
            return Err(CliError::new("cancelled", "Cancelled", details, Some(1)));
        }
    }
    let mut body = Map::new();
    body.insert("chat_id".into(), json!(chat));
    if let Some(text) = caption.filter(|text| !text.is_empty()) {
        body.insert("caption".into(), json!(text));
    }
    let asset_id = resolved
        .get("asset")
        .and_then(|asset| asset.get("id"))
        .cloned()
        .unwrap_or(Value::Null);
    let data = ctx
        .api()
        .await?
        .post(
            &format!("/assets/{}/share/telegram", display_str(Some(&asset_id))),
            Some(Value::Object(body)),
        )
        .await?;
    let mut document = obj(data);
    document.insert("id".into(), asset_id);
    document.insert("path".into(), resolved_path);
    document.insert("chat_id".into(), json!(chat));
    document.insert("encrypted".into(), json!(false));
    ctx.out
        .result(&Value::Object(document), |out: &mut Output, doc: &Value| {
            let text = out.t.t_with("share.sent", &[("path", display_str(doc.get("path")))]);
            out.line(&text);
        });
    Ok(0)
}

pub async fn import_list(ctx: &mut Context) -> Result<i32, CliError> {
    let chat = ctx.flag_i64("list_chat");
    let kind = ctx.flag_str("kind").unwrap_or_else(|| "all".to_string());
    let follow = ctx.flag_bool("all");
    let api = ctx.api().await?;
    let mut items: Vec<Value> = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let page = api
            .get(
                "/telegram/import/media",
                Some(json!({"chat_id": chat, "cursor": cursor, "kind": kind})),
            )
            .await?;
        items.extend(items_of(&page));
        cursor = page
            .get("next_cursor")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
            .map(str::to_string);
        if cursor.is_none() || !follow || items.len() >= IMPORT_LIST_CAP {
            break;
        }
    }
    let document = json!({"chat_id": chat, "items": items, "next_cursor": cursor});
    ctx.out.result(&document, |out: &mut Output, doc: &Value| {
        let t = out.t;
        let rows: Vec<Vec<String>> = items_of(doc)
            .iter()
            .map(|item| {
                vec![
                    display_str(item.get("message_id")),
                    display_str(item.get("kind")),
                    display_str(item.get("filename")),
                    size_text(out, item.get("size_bytes")),
                    date_text(item.get("date")),
                ]
            })
            .collect();
        out.table(
            &[
                t.t("col.id"),
                t.t("col.kind"),
                t.t("col.name"),
                t.t("col.size"),
                t.t("col.date"),
            ],
            &rows,
            Some(&t.t("telegram.no_media")),
        );
    });
    Ok(0)
}

pub async fn import_media(ctx: &mut Context) -> Result<i32, CliError> {
    let Some(chat) = ctx.flag_i64("chat") else {
        return Err(usage("Pass --chat CHAT_ID (see `bento telegram chats`)", Map::new()));
    };
    let all = ctx.flag_bool("all");
    let message_ids: Vec<i64> = ctx
        .flag("message_ids")
        .and_then(Value::as_array)
        .map(|ids| ids.iter().filter_map(Value::as_i64).collect())
        .unwrap_or_default();
    if all == !message_ids.is_empty() {
        return Err(usage("Pass --all or --message-ids ID…", Map::new()));
    }
    let mut body = Map::new();
    body.insert("chat_id".into(), json!(chat));
    body.insert("all".into(), json!(all));
    if !message_ids.is_empty() {
        body.insert("message_ids".into(), json!(message_ids));
    }
    let body = with_space_id(ctx, Value::Object(body)).await?;
    note_destination(ctx).await?;
    let data = ctx.api().await?.post("/telegram/import", Some(body)).await?;
    ctx.out.result(&data, |out: &mut Output, doc: &Value| {
        let count = doc
            .get("queued")
            .map(|value| display_str(Some(value)))
            .unwrap_or_else(|| "0".to_string());
        let text = out.t.t_with(
            "import.queued",
            &[("count", count), ("job", display_str(doc.get("job_id")))],
        );
        out.line(&text);
    });
    Ok(0)
}

pub fn commands() -> Vec<Command> {
    let chat_id = |required: bool, dest: Option<&'static str>| {
        arg(
            &["--chat"],
            "Chat id",
            "Id del chat",
            ArgOptions {
                type_: Some("int"),
                required,
                dest,
                metavar: Some("CHAT_ID"),
                ..Default::default()
            },
        )
    };
    vec![
        Command {
            path: vec!["telegram"],
            summary_en: "Your Telegram chats",
            summary_es: "Tus chats de Telegram",
            runnable: false,
            args: vec![],
            output: "Object",
            hidden: false,
            default_child: None,
        },
        Command {
            path: vec!["telegram", "chats"],
            summary_en: "List Telegram chats (ids for share/import)",
            summary_es: "Lista chats de Telegram (ids para compartir/importar)",
            runnable: true,
            args: vec![
                arg(
                    &["--query"],
                    "Filter by name",
                    "Filtra por nombre",
                    ArgOptions {
                        metavar: Some("Q"),
                        ..Default::default()
                    },
                ),
                arg(
                    &["--limit"],
                    "Maximum chats",
                    "Máximo de chats",
                    ArgOptions {
                        type_: Some("int"),
                        default: Some(json!(30)),
                        ..Default::default()
                    },
                ),
            ],
            output: "TelegramChats",
            hidden: false,
            default_child: None,
        },
        Command {
            path: vec!["share"],
            summary_en: "Send an UNENCRYPTED copy of a file to a Telegram chat",
            summary_es: "Envía una copia SIN CIFRAR de un archivo a un chat de Telegram",
            runnable: true,
            args: vec![
                arg(&["path"], "File", "Archivo", ArgOptions::default()),
                chat_id(true, None),
                arg(
                    &["--caption"],
                    "Message text",
                    "Texto del mensaje",
                    ArgOptions {
                        metavar: Some("TEXT"),
                        ..Default::default()
                    },
                ),
            ],
            output: "ShareResult",
            hidden: false,
            default_child: None,
        },
        Command {
            path: vec!["import"],
            summary_en: "Import media from a Telegram chat into Bento",
            summary_es: "Importa archivos de un chat de Telegram a Bento",
            runnable: true,
            args: vec![
                chat_id(false, None),
                arg(
                    &["--all"],
                    "Import every media message",
                    "Importa todos los archivos",
                    ArgOptions {
                        action: Some("store_true"),
                        ..Default::default()
                    },
                ),
                arg(
                    &["--message-ids"],
                    "Only these message ids",
                    "Solo estos mensajes",
                    ArgOptions {
                        type_: Some("int"),
                        nargs: Some("+"),
                        metavar: Some("ID"),
                        ..Default::default()
                    },
                ),
            ],
            output: "ImportQueued",
            hidden: false,
            default_child: None,
        },
        Command {
            path: vec!["import", "list"],
            summary_en: "List importable media in a chat",
            summary_es: "Lista los archivos importables de un chat",
            runnable: true,
            args: vec![
                chat_id(true, Some("list_chat")),
                arg(
                    &["--kind"],
                    "Media kind",
                    "Tipo de archivo",
                    ArgOptions {
                        choices: Some(vec!["photo", "video", "document", "all"]),
                        default: Some(json!("all")),
                        ..Default::default()
                    },
                ),
                arg(
                    &["--all"],
                    "Follow cursors",
                    "Sigue los cursores",
                    ArgOptions {
                        action: Some("store_true"),
                        ..Default::default()
                    },
                ),
            ],
            output: "TelegramMedia",
            hidden: false,
            default_child: None,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_list_reads_the_chat_from_its_own_dest() {
        let all = commands();
        let list = all
            .iter()
            .find(|command| command.path == vec!["import", "list"])
            .expect("import list");
        let chat = list.args.iter().find(|item| item.flags[0] == "--chat").expect("--chat");
        assert_eq!(chat.options.dest, Some("list_chat"));
        assert!(chat.options.required);
        let import = all
            .iter()
            .find(|command| command.path == vec!["import"])
            .expect("import");
        assert!(import.runnable);
    }

    #[test]
    fn telegram_group_has_no_handler() {
        let all = commands();
        assert!(!all[0].runnable);
    }
}

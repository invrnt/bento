//! Port of `bento/interfaces/cli/commands/devices.py`.
//!
//! Devices: list, rename, remove (prints the new recovery code), acknowledge.

use serde_json::{Map, Value, json};

use crate::catalog::{Arg, ArgOptions, Command, arg};
use crate::commands::common::{cell, date_text, list, map_of, obj, s, truthy};
use crate::commands::vault::show_recovery_code;
use crate::context::Context;
use crate::errors::CliError;
use crate::i18n::py_str;
use crate::output::Output;

fn did(value: &str) -> String {
    value.strip_prefix("id:").unwrap_or(value).to_owned()
}

fn device_rows(out: &Output, devices: &[Value]) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    for device in devices {
        let mut marks = Vec::new();
        if device.get("current").is_some_and(truthy) {
            marks.push(out.t.t("devices.this"));
        }
        if device.get("needs_review").is_some_and(truthy) {
            marks.push(out.t.t("devices.review"));
        }
        if device.get("removed_at").is_some_and(truthy) {
            marks.push(out.t.t("devices.removed"));
        }
        rows.push(vec![
            cell(device.get("name")),
            cell(device.get("platform")),
            date_text(device.get("last_seen_at")),
            marks.join(" "),
            cell(device.get("id")),
        ]);
    }
    rows
}

pub async fn ls(ctx: &mut Context) -> Result<i32, CliError> {
    let include = if ctx.flag_bool("include_removed") {
        Value::Bool(true)
    } else {
        Value::Null
    };
    let params = map_of(vec![("include_removed", include)]);
    let data = ctx.api().await?.get("/devices", Some(Value::Object(params))).await?;
    ctx.out.result(&data, |out, doc| {
        let headers: Vec<String> = ["name", "platform", "seen", "notes", "id"]
            .iter()
            .map(|name| out.t.t(&format!("col.{name}")))
            .collect();
        let rows = device_rows(out, &list(doc, "items"));
        let empty = out.t.t("devices.empty");
        out.table(&headers, &rows, Some(&empty));
    });
    Ok(0)
}

pub async fn rename(ctx: &mut Context) -> Result<i32, CliError> {
    let id = did(&ctx.flag_str("id").unwrap_or_default());
    let body = json!({ "name": ctx.flag_str("name") });
    let device = ctx.api().await?.patch(&format!("/devices/{id}"), Some(body)).await?;
    ctx.out.result(&device, |out, doc| {
        let name = doc.get("name").map(py_str).unwrap_or_default();
        let text = out.t.t_with("devices.renamed", &[("name", name)]);
        out.line(&text);
    });
    Ok(0)
}

pub async fn remove(ctx: &mut Context) -> Result<i32, CliError> {
    let device_id = did(&ctx.flag_str("id").unwrap_or_default());
    let excluded: Vec<String> = ctx.flag_list("exclude").iter().map(|value| did(value)).collect();
    let preview = ctx
        .api()
        .await?
        .get(&format!("/devices/{device_id}/removal-preview"), None)
        .await?;
    if !ctx.out.json_mode {
        let header = ctx.t.t("devices.remove_recipients");
        ctx.out.note(&header);
        for device in list(&preview, "recipients") {
            let id = device.get("id").map(py_str).unwrap_or_default();
            let flag = if excluded.contains(&id) { " ✗" } else { "" };
            let review = if device.get("needs_review").is_some_and(truthy) {
                format!(" ({})", ctx.t.t("devices.review"))
            } else {
                String::new()
            };
            let name = device.get("name").map(py_str).unwrap_or_default();
            ctx.out.note(&format!("  - {name}{review}  {id}{flag}"));
        }
    }
    let question = ctx.t.t_with("devices.remove_confirm", &[("id", device_id.clone())]);
    ctx.require_confirmation("devices remove", &question)?;
    let body = if excluded.is_empty() {
        None
    } else {
        Some(json!({ "exclude_device_ids": excluded }))
    };
    let data = obj(ctx.api().await?.delete(&format!("/devices/{device_id}"), body).await?);
    let code = data.get("recovery_code").map_or_else(|| "None".to_owned(), py_str);
    show_recovery_code(ctx, &code, data.get("recovery_qr").filter(|value| !value.is_null()));
    let document = Value::Object(data);
    ctx.out.result(&document, |out, doc| {
        let count = doc
            .get("removed_device_ids")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let text = out.t.t_with("devices.removed_done", &[("count", count.to_string())]);
        out.line(&text);
    });
    Ok(0)
}

pub async fn ack(ctx: &mut Context) -> Result<i32, CliError> {
    let id = did(&ctx.flag_str("id").unwrap_or_default());
    let device = ctx
        .api()
        .await?
        .post(&format!("/devices/{id}/acknowledge"), None)
        .await?;
    ctx.out.result(&device, |out, doc| {
        let name = doc.get("name").map(py_str).unwrap_or_default();
        let text = out.t.t_with("devices.acknowledged", &[("name", name)]);
        out.line(&text);
    });
    Ok(0)
}

fn id_arg() -> Arg {
    arg(
        &["id"],
        "Device id",
        "Id del dispositivo",
        ArgOptions {
            metavar: Some("ID"),
            ..Default::default()
        },
    )
}

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            path: vec!["devices"],
            summary_en: "Devices connected to your Bento",
            summary_es: "Dispositivos conectados a tu Bento",
            runnable: false,
            args: vec![],
            output: "Object",
            hidden: false,
            default_child: Some("ls"),
        },
        Command {
            path: vec!["devices", "ls"],
            summary_en: "List devices",
            summary_es: "Lista los dispositivos",
            runnable: true,
            args: vec![arg(
                &["--include-removed"],
                "Include removed devices",
                "Incluye los eliminados",
                ArgOptions {
                    action: Some("store_true"),
                    ..Default::default()
                },
            )],
            output: "DeviceList",
            hidden: false,
            default_child: None,
        },
        Command {
            path: vec!["devices", "rename"],
            summary_en: "Rename a device",
            summary_es: "Renombra un dispositivo",
            runnable: true,
            args: vec![
                id_arg(),
                arg(
                    &["name"],
                    "New name",
                    "Nombre nuevo",
                    ArgOptions {
                        metavar: Some("NAME"),
                        ..Default::default()
                    },
                ),
            ],
            output: "Device",
            hidden: false,
            default_child: None,
        },
        Command {
            path: vec!["devices", "remove"],
            summary_en: "Remove a device (rotates keys, prints a new recovery code)",
            summary_es: "Elimina un dispositivo (rota las llaves y muestra un código nuevo)",
            runnable: true,
            args: vec![
                id_arg(),
                arg(
                    &["--exclude"],
                    "Also remove these unknown devices",
                    "Elimina también estos dispositivos desconocidos",
                    ArgOptions {
                        nargs: Some("+"),
                        metavar: Some("ID"),
                        ..Default::default()
                    },
                ),
            ],
            output: "DeviceRemoval",
            hidden: false,
            default_child: None,
        },
        Command {
            path: vec!["devices", "ack"],
            summary_en: "Mark a new device as reviewed",
            summary_es: "Marca un dispositivo nuevo como revisado",
            runnable: true,
            args: vec![id_arg()],
            output: "Device",
            hidden: false,
            default_child: None,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_ids_accept_the_id_prefix() {
        assert_eq!(did("id:dev_2"), "dev_2");
        assert_eq!(did("dev_2"), "dev_2");
    }

    #[test]
    fn catalog_shape() {
        let commands = commands();
        assert_eq!(commands[0].default_child, Some("ls"));
        assert!(commands.iter().skip(1).all(|command| command.runnable));
    }

    #[tokio::test]
    async fn remove_needs_yes_off_a_tty() {
        let api = crate::commands::test_support::FakeApi::start().await;
        api.on(
            "GET",
            "/devices/dev_2/removal-preview",
            vec![json!({"recipients": []}).into()],
        );
        let result = api.cli(&["devices", "remove", "dev_2", "--json"], "").await;
        assert_eq!(result.code, 2);
        assert_eq!(result.error()["code"], json!("confirmation_required"));
        assert!(
            api.requests()
                .iter()
                .all(|request| request.method != "POST" && request.method != "DELETE")
        );
    }

    #[tokio::test]
    async fn remove_with_yes_prints_the_new_recovery_code() {
        let api = crate::commands::test_support::FakeApi::start().await;
        api.on(
            "GET",
            "/devices/dev_2/removal-preview",
            vec![json!({"recipients": [{"id": "dev_1", "name": "Este", "needs_review": false}]}).into()],
        );
        api.on(
            "DELETE",
            "/devices/dev_2",
            vec![
                json!({
                    "device": {"id": "dev_2"},
                    "telegram_session_closed": true,
                    "recovery_code": "NEW1-NEW2",
                    "recovery_qr": {"size": 1, "rows": ["1"]},
                    "removed_device_ids": ["dev_2", "dev_3"]
                })
                .into(),
            ],
        );
        let result = api
            .cli(
                &[
                    "devices",
                    "remove",
                    "id:dev_2",
                    "--exclude",
                    "dev_3",
                    "--yes",
                    "--lang",
                    "es",
                ],
                "",
            )
            .await;
        assert_eq!(result.code, 0, "{}", result.stderr);
        assert_eq!(
            api.calls("DELETE", "/devices/dev_2")[0].json(),
            json!({"exclude_device_ids": ["dev_3"]})
        );
        assert!(result.stdout.contains("NEW1-NEW2"), "{}", result.stdout);
        assert!(
            result.stdout.contains("Dispositivos eliminados: 2"),
            "{}",
            result.stdout
        );
    }
}

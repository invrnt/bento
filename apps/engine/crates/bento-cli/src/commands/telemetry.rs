//! Usage statistics: see what is sent, turn it off or on, renew the pseudonym, delete what was sent.

use serde_json::{Value, json};

use crate::catalog::Command;
use crate::context::Context;
use crate::errors::CliError;
use crate::output::Output;

fn text(value: Option<&Value>) -> String {
    value.map_or_else(String::new, crate::i18n::display_str)
}

pub fn render_status(out: &mut Output, data: &Value) {
    let t = out.t;
    let level = text(data.get("level"));
    let source = text(data.get("source"));
    let sent = data.get("sent").and_then(Value::as_array).map_or(0, Vec::len);
    let last = data
        .get("sent")
        .and_then(Value::as_array)
        .and_then(|sent| sent.first())
        .map(|first| crate::commands::common::date_text(first.get("sent_at")));
    let mut pairs = vec![
        (t.t("telemetry.level"), Some(t.t(&format!("telemetry.level.{level}")))),
        (
            t.t("telemetry.source"),
            Some(t.t(&format!("telemetry.source.{source}"))),
        ),
        (t.t("telemetry.sent"), Some(sent.to_string())),
    ];
    if let Some(last) = last {
        pairs.push((t.t("telemetry.last"), Some(last)));
    }
    if let Some(install) = data.get("install").and_then(Value::as_str) {
        pairs.push((t.t("telemetry.install"), Some(install.to_string())));
    }
    out.fields(&pairs);
    out.note(&t.t("telemetry.more"));
}

pub async fn status(ctx: &mut Context) -> Result<i32, CliError> {
    let data = ctx.api().await?.get("/telemetry", None).await?;
    ctx.out.result(&data, render_status);
    Ok(0)
}

async fn set(ctx: &mut Context, level: &str) -> Result<i32, CliError> {
    let data = ctx
        .api()
        .await?
        .put("/telemetry", Some(json!({ "level": level })))
        .await?;
    ctx.out.result(&data, render_status);
    Ok(0)
}

pub async fn on(ctx: &mut Context) -> Result<i32, CliError> {
    set(ctx, "minimal").await
}

pub async fn off(ctx: &mut Context) -> Result<i32, CliError> {
    set(ctx, "off").await
}

pub async fn reset(ctx: &mut Context) -> Result<i32, CliError> {
    let data = ctx.api().await?.post("/telemetry/reset", None).await?;
    ctx.out.result(&data, render_status);
    Ok(0)
}

pub async fn delete(ctx: &mut Context) -> Result<i32, CliError> {
    let data = ctx.api().await?.post("/telemetry/forget", None).await?;
    ctx.out.result(&data, render_status);
    Ok(0)
}

pub fn commands() -> Vec<Command> {
    let command = |path: &[&'static str], en: &'static str, es: &'static str| Command {
        path: path.to_vec(),
        summary_en: en,
        summary_es: es,
        runnable: true,
        args: vec![],
        output: "Object",
        hidden: false,
        default_child: None,
    };
    vec![
        Command {
            path: vec!["telemetry"],
            summary_en: "Usage statistics (what is sent, on or off)",
            summary_es: "Estadísticas de uso (qué se envía, encender o apagar)",
            runnable: false,
            args: vec![],
            output: "Object",
            hidden: false,
            default_child: Some("status"),
        },
        command(
            &["telemetry", "status"],
            "Show the level, why, and what was sent",
            "Muestra el nivel, por qué y qué se envió",
        ),
        command(
            &["telemetry", "on"],
            "Send pseudonymous usage statistics",
            "Envía estadísticas de uso seudónimas",
        ),
        command(
            &["telemetry", "off"],
            "Stop sending usage statistics",
            "Deja de enviar estadísticas de uso",
        ),
        command(
            &["telemetry", "reset"],
            "Start again with a new pseudonym",
            "Empieza de nuevo con un seudónimo nuevo",
        ),
        command(
            &["telemetry", "delete"],
            "Delete the statistics already sent",
            "Borra las estadísticas ya enviadas",
        ),
    ]
}

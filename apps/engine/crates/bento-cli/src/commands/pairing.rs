//! Stremio-like pairing: `bento pair` on a device that has the vault, `bento join CODE` on the new one.
//!
//! Reverse flow: `bento pair show-code` on the new device, `bento pair add CODE` on one that has the vault.

use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde_json::{Map, Value, json};

use crate::catalog::{ArgOptions, Command, arg};
use crate::commands::account::show_qr;
use crate::commands::common::obj;
use crate::context::Context;
use crate::errors::{CliError, EXIT_USAGE};
use crate::output::{Output, human_date};

pub const POLL_SECONDS: f64 = if cfg!(test) { 0.0 } else { 1.0 };
pub const TERMINAL_FAILURES: [&str; 4] = ["rejected", "failed", "expired", "cancelled"];
pub const AFTER_APPROVAL_SECONDS: f64 = 600.0;

// Small JSON helpers ------------------------------------------------------------------------------

/// Display text of a value; a missing key reads as `None`.
fn display_str(value: Option<&Value>) -> String {
    value.map_or_else(|| "None".to_string(), crate::i18n::display_str)
}

fn str_of<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key).and_then(Value::as_str)
}

fn truthy(value: Option<&Value>) -> bool {
    value.is_some_and(crate::commands::common::truthy)
}

fn peer_name(pairing: &Map<String, Value>) -> String {
    pairing
        .get("peer")
        .and_then(Value::as_object)
        .and_then(|peer| peer.get("device_name"))
        .map(|name| display_str(Some(name)))
        .unwrap_or_else(|| "?".to_string())
}

fn sleep_secs(seconds: f64) -> tokio::time::Sleep {
    tokio::time::sleep(Duration::from_secs_f64(seconds))
}

fn secs(seconds: f64) -> Duration {
    Duration::from_secs_f64(seconds.max(0.0))
}

// Helpers -----------------------------------------------------------------------------------------

fn pid(value: &str) -> &str {
    value.strip_prefix("id:").unwrap_or(value)
}

pub fn pairing_error(pairing: &Map<String, Value>) -> CliError {
    let state = display_str(pairing.get("state"));
    let error = pairing
        .get("error")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let code = str_of(&error, "code")
        .filter(|c| !c.is_empty())
        .map(str::to_string)
        .unwrap_or(format!("pairing_{state}"));
    let message = str_of(&error, "message")
        .filter(|m| !m.is_empty())
        .map(str::to_string)
        .unwrap_or(format!("Pairing {state}"));
    let mut details = Map::new();
    details.insert("pairing_id".into(), pairing.get("id").cloned().unwrap_or(Value::Null));
    details.insert("state".into(), Value::String(state));
    CliError::new(&code, &message, details, Some(4))
}

fn expires_in(pairing: &Map<String, Value>) -> f64 {
    let raw = display_str(pairing.get("expires_at"));
    match DateTime::parse_from_rfc3339(&raw) {
        Ok(expires) => {
            let remaining = (expires.with_timezone(&Utc) - Utc::now()).num_milliseconds() as f64 / 1000.0;
            (remaining + 5.0).max(5.0)
        }
        Err(_) => 300.0,
    }
}

pub fn sas_text(pairing: &Map<String, Value>) -> String {
    pairing
        .get("sas")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| display_str(Some(item)))
                .collect::<Vec<_>>()
                .join("   ")
        })
        .unwrap_or_default()
}

// Rendering ---------------------------------------------------------------------------------------

pub fn render_pairing(out: &mut Output, data: &Value) {
    let empty = Map::new();
    let pairing = data.as_object().unwrap_or(&empty);
    let t = out.t;
    let mut pairs: Vec<(String, Option<String>)> = vec![
        ("id".to_string(), field_text(pairing.get("id"))),
        (
            t.t("pair.state"),
            Some(t.t(&format!("pair.state.{}", display_str(pairing.get("state"))))),
        ),
    ];
    if truthy(pairing.get("code")) {
        pairs.push((t.t("pair.code"), Some(display_str(pairing.get("code")))));
    }
    if truthy(pairing.get("peer")) {
        let name = pairing
            .get("peer")
            .and_then(Value::as_object)
            .and_then(|peer| peer.get("device_name"));
        pairs.push((t.t("pair.peer"), field_text(name)));
    }
    if truthy(pairing.get("sas")) {
        pairs.push((t.t("pair.sas"), Some(sas_text(pairing))));
    }
    if truthy(pairing.get("error")) {
        let error = pairing
            .get("error")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        pairs.push((
            t.t("sync.error"),
            Some(t.error_message(
                str_of(&error, "code").unwrap_or(""),
                str_of(&error, "message").unwrap_or(""),
                &Map::new(),
            )),
        ));
    }
    pairs.push((
        t.t("pair.expires"),
        Some(human_date(pairing.get("expires_at").and_then(Value::as_str))),
    ));
    out.fields(&pairs);
}

/// `Output.fields` shows `-` for None or an empty string.
fn field_text(value: Option<&Value>) -> Option<String> {
    match value {
        None | Some(Value::Null) => None,
        other => Some(display_str(other)),
    }
}

fn announce_code(ctx: &mut Context, pairing: &Map<String, Value>, reverse: bool) {
    let t = ctx.t;
    if ctx.out.json_mode {
        let mut event = Map::new();
        for key in ["id", "code", "link", "web_link", "expires_at"] {
            event.insert(key.to_string(), pairing.get(key).cloned().unwrap_or(Value::Null));
        }
        // The code is printed on purpose: the person types it on the other device.
        ctx.out.event("pairing_code", Value::Object(event));
        show_qr(
            ctx,
            pairing.get("qr").filter(|qr| truthy(Some(qr))),
            &t.t("pair.qr_title"),
            None,
        );
        return;
    }
    let code = display_str(pairing.get("code"));
    ctx.out.line(&t.t(if reverse {
        "pair.show_code_title"
    } else {
        "pair.code_title"
    }));
    ctx.out.line("");
    ctx.out.line(&format!("    {code}"));
    ctx.out.line("");
    ctx.out.line(&t.t_with(
        if reverse { "pair.show_code_how" } else { "pair.code_how" },
        &[("code", code.clone())],
    ));
    if truthy(pairing.get("web_link")) {
        ctx.out
            .line(&t.t_with("pair.web_link", &[("link", display_str(pairing.get("web_link")))]));
    }
    if truthy(pairing.get("link")) {
        ctx.out
            .line(&t.t_with("pair.link", &[("link", display_str(pairing.get("link")))]));
    }
    show_qr(
        ctx,
        pairing.get("qr").filter(|qr| truthy(Some(qr))),
        &t.t("pair.qr_title"),
        None,
    );
    ctx.out.line(&t.t_with(
        "pair.expires_at",
        &[("time", human_date(pairing.get("expires_at").and_then(Value::as_str)))],
    ));
}

fn sas_event(pairing_id: &str, pairing: &Map<String, Value>) -> Value {
    json!({
        "id": pairing_id,
        "sas": pairing.get("sas").cloned().unwrap_or(Value::Null),
        "peer": pairing.get("peer").cloned().unwrap_or(Value::Null),
    })
}

// Host --------------------------------------------------------------------------------------------

pub async fn follow_host(
    ctx: &mut Context,
    mut pairing: Map<String, Value>,
    approve: bool,
) -> Result<Map<String, Value>, CliError> {
    let t = ctx.t;
    let pairing_id = display_str(pairing.get("id"));
    let mut deadline = Instant::now() + secs(expires_in(&pairing));
    let mut announced_sas = false;
    let mut waiting_note = false;
    loop {
        let state = str_of(&pairing, "state").unwrap_or("").to_string();
        if state == "completed" {
            return Ok(pairing);
        }
        if TERMINAL_FAILURES.contains(&state.as_str()) {
            return Err(pairing_error(&pairing));
        }
        if state == "awaiting_approval" && truthy(pairing.get("sas")) {
            if !announced_sas {
                ctx.out
                    .note(&t.t_with("pair.peer_connected", &[("peer", peer_name(&pairing))]));
                ctx.out.note(&t.t_with("pair.sas_host", &[("sas", sas_text(&pairing))]));
                ctx.out.event("pairing_sas", sas_event(&pairing_id, &pairing));
                announced_sas = true;
            }
            if approve {
                pairing = obj(ctx
                    .api()
                    .await?
                    .post(&format!("/pairing/{pairing_id}/approve"), None)
                    .await?);
                deadline = Instant::now() + secs(AFTER_APPROVAL_SECONDS);
                continue;
            }
            if ctx.out.interactive() && !ctx.out.json_mode {
                if ctx.out.confirm(&t.t("pair.sas_question"), false)? {
                    pairing = obj(ctx
                        .api()
                        .await?
                        .post(&format!("/pairing/{pairing_id}/approve"), None)
                        .await?);
                    deadline = Instant::now() + secs(AFTER_APPROVAL_SECONDS);
                } else {
                    pairing = obj(ctx
                        .api()
                        .await?
                        .post(&format!("/pairing/{pairing_id}/reject"), None)
                        .await?);
                }
                continue;
            }
            return Err(CliError::new(
                "confirmation_required",
                "The other device is waiting: compare the emojis and approve",
                obj(json!({
                    "pairing_id": pairing_id,
                    "sas": pairing.get("sas").cloned().unwrap_or(Value::Null),
                    "peer": pairing.get("peer").cloned().unwrap_or(Value::Null),
                    "next": format!("bento pair approve {pairing_id}"),
                })),
                Some(EXIT_USAGE),
            ));
        }
        if !waiting_note && state == "waiting" {
            ctx.out.note(&t.t("pair.waiting_guest"));
            waiting_note = true;
        }
        if Instant::now() >= deadline {
            return Err(CliError::new(
                "pairing_expired",
                "The pairing code expired",
                obj(json!({"pairing_id": pairing_id, "next": "bento pair --wait"})),
                Some(4),
            ));
        }
        sleep_secs(POLL_SECONDS).await;
        pairing = obj(ctx.api().await?.get(&format!("/pairing/{pairing_id}"), None).await?);
    }
}

fn render_host_done(out: &mut Output, data: &Value) {
    let empty = Map::new();
    let pairing = data.as_object().unwrap_or(&empty);
    let text = out.t.t_with("pair.host_done", &[("peer", peer_name(pairing))]);
    out.line(&text);
}

fn render_join_done(out: &mut Output, _data: &Value) {
    let text = out.t.t("pair.join_done");
    out.line(&text);
}

pub async fn pair_host(ctx: &mut Context) -> Result<i32, CliError> {
    let wait = ctx.flag_bool("wait");
    let approve = ctx.flag_bool("approve");
    let mut pairing = obj(ctx.api().await?.post("/pairing/host", None).await?);
    announce_code(ctx, &pairing, false);
    if wait || approve {
        pairing = follow_host(ctx, pairing, approve).await?;
        ctx.out.result(&Value::Object(pairing), render_host_done);
        return Ok(0);
    }
    ctx.out
        .result(&Value::Object(pairing), |out: &mut Output, data: &Value| {
            let text = out.t.t_with("pair.follow_hint", &[("id", display_str(data.get("id")))]);
            out.note(&text);
        });
    Ok(0)
}

/// Reverse flow, host side: add the new device that shows this code. Always asks for (or auto-) approval.
pub async fn pair_add(ctx: &mut Context) -> Result<i32, CliError> {
    let code = ctx.flag_str("code").unwrap_or_default();
    let approve = ctx.flag_bool("approve");
    let no_wait = ctx.flag_bool("no_wait");
    let mut pairing = obj(ctx
        .api()
        .await?
        .post("/pairing/add-device", Some(json!({"code": code.trim()})))
        .await?);
    if no_wait {
        ctx.out.result(&Value::Object(pairing), render_pairing);
        return Ok(0);
    }
    pairing = follow_host(ctx, pairing, approve).await?;
    ctx.out.result(&Value::Object(pairing), render_host_done);
    Ok(0)
}

// Guest -------------------------------------------------------------------------------------------

pub async fn follow_guest(
    ctx: &mut Context,
    mut pairing: Map<String, Value>,
    fallback: bool,
) -> Result<Map<String, Value>, CliError> {
    let t = ctx.t;
    let pairing_id = display_str(pairing.get("id"));
    let mut deadline = Instant::now() + secs(expires_in(&pairing));
    let mut shown_sas = false;
    let mut shown_qr: Option<Value> = None;
    let mut last_progress: Option<(i64, i64)> = None;
    loop {
        let state = str_of(&pairing, "state").unwrap_or("").to_string();
        if state == "completed" {
            return Ok(pairing);
        }
        if TERMINAL_FAILURES.contains(&state.as_str()) {
            return Err(pairing_error(&pairing));
        }
        if state == "awaiting_approval" && truthy(pairing.get("sas")) && !shown_sas {
            shown_sas = true;
            ctx.out.event("pairing_sas", sas_event(&pairing_id, &pairing));
            if fallback {
                let number = pairing.get("number").and_then(Value::as_i64);
                let question = match number {
                    Some(number) => {
                        let number = number.to_string();
                        ctx.out.note(&t.t_with(
                            "pair.number_guest",
                            &[("number", number.clone()), ("sas", sas_text(&pairing))],
                        ));
                        t.t_with("pair.number_confirm", &[("number", number)])
                    }
                    None => {
                        ctx.out
                            .note(&t.t_with("pair.sas_fallback", &[("sas", sas_text(&pairing))]));
                        t.t("pair.sas_question")
                    }
                };
                if ctx.out.interactive() && !ctx.out.json_mode {
                    if ctx.out.confirm(&question, false)? {
                        pairing = obj(ctx
                            .api()
                            .await?
                            .post(&format!("/pairing/{pairing_id}/confirm"), None)
                            .await?);
                    } else {
                        pairing = obj(ctx.api().await?.delete(&format!("/pairing/{pairing_id}"), None).await?);
                    }
                    continue;
                }
                return Err(CliError::new(
                    "confirmation_required",
                    "Pick the number (or compare the emojis) on the other device, then confirm",
                    obj(json!({
                        "pairing_id": pairing_id,
                        "sas": pairing.get("sas").cloned().unwrap_or(Value::Null),
                        "number": pairing.get("number").cloned().unwrap_or(Value::Null),
                        "next": format!("bento pair confirm {pairing_id}"),
                    })),
                    Some(EXIT_USAGE),
                ));
            }
            ctx.out
                .note(&t.t_with("pair.sas_guest", &[("sas", sas_text(&pairing))]));
        }
        let telegram_qr = pairing.get("telegram_qr").cloned().unwrap_or(Value::Null);
        if state == "needs_telegram_login" && truthy(Some(&telegram_qr)) && shown_qr.as_ref() != Some(&telegram_qr) {
            shown_qr = Some(telegram_qr.clone());
            ctx.out
                .event("login_qr", json!({"pairing_id": pairing_id, "qr": telegram_qr}));
            show_qr(
                ctx,
                Some(&telegram_qr),
                &t.t("pair.telegram_login_title"),
                Some(&t.t("login.qr_hint")),
            );
            deadline = Instant::now() + secs(AFTER_APPROVAL_SECONDS);
        }
        if state == "approving" || state == "bootstrapping" {
            deadline = deadline.max(Instant::now() + secs(60.0));
            if state == "bootstrapping" {
                let progress = bootstrap_progress(ctx).await;
                if let Some((done, total)) = progress
                    && progress != last_progress
                {
                    ctx.out.note(&t.t_with(
                        "pair.bootstrapping",
                        &[("done", done.to_string()), ("total", total.to_string())],
                    ));
                    last_progress = progress;
                }
            }
        }
        if Instant::now() >= deadline {
            return Err(CliError::new(
                "pairing_expired",
                "The pairing timed out",
                obj(json!({"pairing_id": pairing_id})),
                Some(4),
            ));
        }
        sleep_secs(POLL_SECONDS).await;
        pairing = obj(ctx.api().await?.get(&format!("/pairing/{pairing_id}"), None).await?);
    }
}

fn int_of(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::Number(number)) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|n| n as i64))
            .unwrap_or(0),
        Some(Value::String(text)) => text.trim().parse().unwrap_or(0),
        Some(Value::Bool(flag)) => i64::from(*flag),
        _ => 0,
    }
}

async fn bootstrap_progress(ctx: &mut Context) -> Option<(i64, i64)> {
    let api = ctx.api().await.ok()?;
    let sync = api.get("/sync/status", None).await.ok()?;
    let bootstrap = sync.as_object()?.get("bootstrap")?;
    if !truthy(Some(bootstrap)) {
        return None;
    }
    let bootstrap = bootstrap.as_object()?;
    Some((int_of(bootstrap.get("done")), int_of(bootstrap.get("total"))))
}

pub async fn join_flow(ctx: &mut Context, code: &str, wait: bool) -> Result<Map<String, Value>, CliError> {
    let pairing = obj(ctx
        .api()
        .await?
        .post("/pairing/join", Some(json!({"code": code.trim()})))
        .await?);
    if !wait {
        return Ok(pairing);
    }
    let note = ctx.t.t("pair.joining");
    ctx.out.note(&note);
    follow_guest(ctx, pairing, false).await
}

pub async fn join(ctx: &mut Context) -> Result<i32, CliError> {
    let code = ctx.flag_str("code").unwrap_or_default();
    let no_wait = ctx.flag_bool("no_wait");
    let pairing = join_flow(ctx, &code, !no_wait).await?;
    let completed = str_of(&pairing, "state") == Some("completed");
    if completed {
        ctx.out.result(&Value::Object(pairing), render_join_done);
    } else {
        ctx.out.result(&Value::Object(pairing), render_pairing);
    }
    Ok(0)
}

/// Reverse flow, guest side: show a code for a device that already has the vault to add.
pub async fn pair_show_code(ctx: &mut Context) -> Result<i32, CliError> {
    let no_wait = ctx.flag_bool("no_wait");
    let mut pairing = obj(ctx.api().await?.post("/pairing/show-code", None).await?);
    announce_code(ctx, &pairing, true);
    if no_wait {
        ctx.out.result(&Value::Object(pairing), render_pairing);
        return Ok(0);
    }
    pairing = follow_guest(ctx, pairing, false).await?;
    ctx.out.result(&Value::Object(pairing), render_join_done);
    Ok(0)
}

// Explicit control --------------------------------------------------------------------------------

fn show(ctx: &mut Context, pairing: Value) -> Result<i32, CliError> {
    ctx.out.result(&pairing, render_pairing);
    Ok(0)
}

fn id_arg(ctx: &Context) -> String {
    pid(&ctx.flag_str("id").unwrap_or_default()).to_string()
}

fn request_arg(ctx: &Context) -> String {
    pid(&ctx.flag_str("request").unwrap_or_default()).to_string()
}

pub async fn pair_status(ctx: &mut Context) -> Result<i32, CliError> {
    let id = id_arg(ctx);
    let data = ctx.api().await?.get(&format!("/pairing/{id}"), None).await?;
    show(ctx, data)
}

pub async fn pair_approve(ctx: &mut Context) -> Result<i32, CliError> {
    let id = id_arg(ctx);
    let data = ctx.api().await?.post(&format!("/pairing/{id}/approve"), None).await?;
    show(ctx, data)
}

pub async fn pair_reject(ctx: &mut Context) -> Result<i32, CliError> {
    let id = id_arg(ctx);
    let data = ctx.api().await?.post(&format!("/pairing/{id}/reject"), None).await?;
    show(ctx, data)
}

pub async fn pair_cancel(ctx: &mut Context) -> Result<i32, CliError> {
    let id = id_arg(ctx);
    let data = ctx.api().await?.delete(&format!("/pairing/{id}"), None).await?;
    show(ctx, data)
}

pub async fn pair_confirm(ctx: &mut Context) -> Result<i32, CliError> {
    let id = id_arg(ctx);
    let wait = ctx.flag_bool("wait");
    let mut pairing = obj(ctx.api().await?.post(&format!("/pairing/{id}/confirm"), None).await?);
    if wait {
        pairing = follow_guest(ctx, pairing, true).await?;
    }
    show(ctx, Value::Object(pairing))
}

pub async fn pair_request(ctx: &mut Context) -> Result<i32, CliError> {
    let no_wait = ctx.flag_bool("no_wait");
    let mut pairing = obj(ctx.api().await?.post("/pairing/request", None).await?);
    let note = ctx.t.t("pair.request_sent");
    ctx.out.note(&note);
    if !no_wait {
        pairing = follow_guest(ctx, pairing, true).await?;
    }
    show(ctx, Value::Object(pairing))
}

pub async fn pair_requests(ctx: &mut Context) -> Result<i32, CliError> {
    let data = ctx.api().await?.get("/pairing/requests", None).await?;
    ctx.out.result(&data, |out: &mut Output, doc: &Value| {
        let t = out.t;
        let rows: Vec<Vec<String>> = doc
            .get("items")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .map(|item| {
                        vec![
                            display_str(item.get("id")),
                            display_str(item.get("device_name")),
                            display_str(item.get("platform")),
                            human_date(item.get("created_at").and_then(Value::as_str)),
                        ]
                    })
                    .collect()
            })
            .unwrap_or_default();
        out.table(
            &[t.t("col.id"), t.t("col.name"), t.t("col.platform"), t.t("col.created")],
            &rows,
            Some(&t.t("pair.no_requests")),
        );
    });
    Ok(0)
}

pub async fn pair_review(ctx: &mut Context) -> Result<i32, CliError> {
    let t = ctx.t;
    let request_id = request_arg(ctx);
    let mut pairing = obj(ctx
        .api()
        .await?
        .post(&format!("/pairing/requests/{request_id}/review"), None)
        .await?);
    if let Some(choices) = choices_text(&pairing) {
        // Number confirmation: the person types the number the new device shows; anything else refuses it.
        ctx.out.note(&t.t_with("pair.number_host", &[("choices", choices)]));
        if ctx.out.interactive() && !ctx.out.json_mode {
            let answer = ctx.out.prompt(&t.t("pair.number_question"), false)?;
            let (path, body) = match answer.trim().parse::<i64>() {
                Ok(number) => ("approve", Some(json!({ "number": number }))),
                Err(_) => ("reject", None),
            };
            pairing = obj(ctx
                .api()
                .await?
                .post(&format!("/pairing/requests/{request_id}/{path}"), body)
                .await?);
        }
    } else if truthy(pairing.get("sas")) {
        ctx.out.note(&t.t_with("pair.sas_host", &[("sas", sas_text(&pairing))]));
        if ctx.out.interactive() && !ctx.out.json_mode {
            let path = if ctx.out.confirm(&t.t("pair.sas_question"), false)? {
                "approve"
            } else {
                "reject"
            };
            pairing = obj(ctx
                .api()
                .await?
                .post(&format!("/pairing/requests/{request_id}/{path}"), None)
                .await?);
        }
    }
    show(ctx, Value::Object(pairing))
}

pub async fn pair_accept(ctx: &mut Context) -> Result<i32, CliError> {
    let request_id = request_arg(ctx);
    let body = ctx.flag_i64("number").map(|number| json!({ "number": number }));
    let data = ctx
        .api()
        .await?
        .post(&format!("/pairing/requests/{request_id}/approve"), body)
        .await?;
    show(ctx, data)
}

/// `47 · 12 · 83`: the choices a review shows, in their order.
fn choices_text(pairing: &Map<String, Value>) -> Option<String> {
    let choices = pairing.get("number_choices")?.as_array()?;
    Some(
        choices
            .iter()
            .map(|choice| display_str(Some(choice)))
            .collect::<Vec<_>>()
            .join(" · "),
    )
}

pub async fn pair_deny(ctx: &mut Context) -> Result<i32, CliError> {
    let request_id = request_arg(ctx);
    let data = ctx
        .api()
        .await?
        .post(&format!("/pairing/requests/{request_id}/reject"), None)
        .await?;
    show(ctx, data)
}

// Catalog -----------------------------------------------------------------------------------------

fn id_param() -> crate::catalog::Arg {
    arg(
        &["id"],
        "Pairing id (pair_…)",
        "Id de la vinculación (pair_…)",
        ArgOptions {
            metavar: Some("ID"),
            ..Default::default()
        },
    )
}

fn req_param() -> crate::catalog::Arg {
    arg(
        &["request"],
        "Request id",
        "Id de la solicitud",
        ArgOptions {
            metavar: Some("REQ"),
            ..Default::default()
        },
    )
}

fn number_param() -> crate::catalog::Arg {
    arg(
        &["--number"],
        "The number the new device shows (required when the review lists numbers)",
        "El número que muestra el dispositivo nuevo (obligatorio si la revisión muestra números)",
        ArgOptions {
            metavar: Some("N"),
            type_: Some("int"),
            ..Default::default()
        },
    )
}

fn flag(flags: &[&'static str], en: &'static str, es: &'static str) -> crate::catalog::Arg {
    arg(
        flags,
        en,
        es,
        ArgOptions {
            action: Some("store_true"),
            ..Default::default()
        },
    )
}

fn pairing_command(
    path: &[&'static str],
    summary_en: &'static str,
    summary_es: &'static str,
    args: Vec<crate::catalog::Arg>,
) -> Command {
    Command {
        path: path.to_vec(),
        summary_en,
        summary_es,
        runnable: true,
        args,
        output: "Pairing",
        hidden: false,
        default_child: None,
    }
}

pub fn commands() -> Vec<Command> {
    vec![
        pairing_command(
            &["pair"],
            "Show a code to add another device (run `bento join CODE` there)",
            "Muestra un código para añadir otro dispositivo (allí: `bento join CÓDIGO`)",
            vec![
                flag(
                    &["--wait"],
                    "Wait for the other device and ask to approve",
                    "Espera al otro dispositivo y pide aprobar",
                ),
                flag(
                    &["--approve"],
                    "Approve automatically once it connects (on explicit user instruction)",
                    "Aprueba automáticamente al conectar (solo si la persona lo pidió)",
                ),
            ],
        ),
        pairing_command(
            &["pair", "status"],
            "Pairing session state",
            "Estado de una vinculación",
            vec![id_param()],
        ),
        pairing_command(
            &["pair", "approve"],
            "Approve the waiting device",
            "Aprueba el dispositivo en espera",
            vec![id_param()],
        ),
        pairing_command(
            &["pair", "reject"],
            "Reject the waiting device",
            "Rechaza el dispositivo en espera",
            vec![id_param()],
        ),
        pairing_command(
            &["pair", "cancel"],
            "Cancel a pairing session",
            "Cancela una vinculación",
            vec![id_param()],
        ),
        pairing_command(
            &["pair", "confirm"],
            "New device (fallback): the emojis match",
            "Dispositivo nuevo (alternativa): los emojis coinciden",
            vec![
                id_param(),
                flag(&["--wait"], "Wait until the keys arrive", "Espera a recibir las llaves"),
            ],
        ),
        pairing_command(
            &["pair", "request"],
            "New device: ask your other devices through Telegram (no code)",
            "Dispositivo nuevo: pide acceso a tus otros dispositivos por Telegram (sin código)",
            vec![flag(&["--no-wait"], "Return immediately", "Vuelve enseguida")],
        ),
        pairing_command(
            &["pair", "show-code"],
            "New device: show a code for a device that has your Bento to add (`bento pair add CODE` there)",
            "Dispositivo nuevo: muestra un código para que otro dispositivo con tu Bento lo añada (allí: `bento pair add CÓDIGO`)",
            vec![flag(
                &["--no-wait"],
                "Return after showing the code",
                "Vuelve tras mostrar el código",
            )],
        ),
        pairing_command(
            &["pair", "add"],
            "Add the new device that shows this code (only a code on your own screen)",
            "Añade el dispositivo nuevo que muestra este código (solo un código de tu propia pantalla)",
            vec![
                arg(
                    &["code"],
                    "Code shown by the new device (or its bento://add link)",
                    "Código que muestra el dispositivo nuevo (o su enlace bento://add)",
                    ArgOptions {
                        metavar: Some("CODE_OR_LINK"),
                        ..Default::default()
                    },
                ),
                flag(
                    &["--approve"],
                    "Approve automatically once it connects (on explicit user instruction)",
                    "Aprueba automáticamente al conectar (solo si la persona lo pidió)",
                ),
                flag(
                    &["--no-wait"],
                    "Return after joining the session",
                    "Vuelve tras unirte a la sesión",
                ),
            ],
        ),
        Command {
            output: "PairingRequests",
            ..pairing_command(
                &["pair", "requests"],
                "Access requests from new devices",
                "Solicitudes de acceso de dispositivos nuevos",
                vec![],
            )
        },
        pairing_command(
            &["pair", "review"],
            "Review a request (shows the emojis)",
            "Revisa una solicitud (muestra los emojis)",
            vec![req_param()],
        ),
        pairing_command(
            &["pair", "accept"],
            "Accept a reviewed request",
            "Acepta una solicitud revisada",
            vec![req_param(), number_param()],
        ),
        pairing_command(
            &["pair", "deny"],
            "Deny a request",
            "Rechaza una solicitud",
            vec![req_param()],
        ),
        pairing_command(
            &["join"],
            "Join your Bento with the code shown on another device",
            "Únete a tu Bento con el código que muestra otro dispositivo",
            vec![
                arg(
                    &["code"],
                    "Code (K7Q2-MXR9-T4WA) or bento:// / https link",
                    "Código (K7Q2-MXR9-T4WA) o enlace bento:// / https",
                    ArgOptions {
                        metavar: Some("CODE_OR_LINK"),
                        ..Default::default()
                    },
                ),
                flag(
                    &["--no-wait"],
                    "Return after joining the session",
                    "Vuelve tras unirte a la sesión",
                ),
            ],
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pid_strips_the_id_prefix() {
        assert_eq!(pid("id:pair_1"), "pair_1");
        assert_eq!(pid("pair_1"), "pair_1");
    }

    #[test]
    fn sas_is_joined_with_three_spaces() {
        let pairing = obj(json!({"sas": ["🐶", "🍕", "🚀"]}));
        assert_eq!(sas_text(&pairing), "🐶   🍕   🚀");
        assert_eq!(sas_text(&Map::new()), "");
    }

    #[test]
    fn pairing_error_uses_the_api_error_or_the_state() {
        let failed = pairing_error(&obj(json!({"id": "pair_1", "state": "rejected"})));
        assert_eq!(failed.code, "pairing_rejected");
        assert_eq!(failed.message, "Pairing rejected");
        assert_eq!(failed.exit_code, 4);
        assert_eq!(failed.details.get("pairing_id"), Some(&json!("pair_1")));
        let explicit = pairing_error(&obj(json!({
            "id": "pair_2",
            "state": "failed",
            "error": {"code": "pairing_room_not_found", "message": "gone"},
        })));
        assert_eq!(explicit.code, "pairing_room_not_found");
        assert_eq!(explicit.message, "gone");
        assert_eq!(explicit.details.get("state"), Some(&json!("failed")));
    }

    #[test]
    fn expiry_has_a_floor_and_a_fallback() {
        assert_eq!(expires_in(&obj(json!({"expires_at": "nope"}))), 300.0);
        assert_eq!(
            expires_in(&obj(json!({"expires_at": "2000-01-01T00:00:00+00:00"}))),
            5.0
        );
        let later = (Utc::now() + chrono::Duration::seconds(100)).to_rfc3339();
        let value = expires_in(&obj(json!({"expires_at": later})));
        assert!(value > 100.0 && value <= 105.5, "{value}");
    }

    #[test]
    fn catalog_paths_are_unique_and_keep_their_names() {
        let paths: Vec<Vec<&str>> = commands().into_iter().map(|command| command.path).collect();
        assert!(paths.contains(&vec!["pair"]));
        assert!(paths.contains(&vec!["pair", "show-code"]));
        assert!(paths.contains(&vec!["join"]));
        let mut unique = paths.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), paths.len());
    }
}

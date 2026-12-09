//! `bento setup`: the one command a person runs. Resumable from any step.
//!
//! start/locate Bento → Telegram sign-in → create the vault (first device) or join it (pairing code, Sync
//! fallback, or recovery code) → backup suggestions. Off a TTY (or with --json) it never prompts: it performs
//! only the steps whose inputs were given and returns the current `step` with the `next` commands.

use serde_json::{Map, Value, json};

use crate::catalog::{ArgOptions, Command, arg};
use crate::commands::account::{LoginFlowOptions, login_flow};
use crate::commands::common::obj;
use crate::commands::pairing::{follow_guest, join_flow};
use crate::commands::vault::{create_vault, unlock_vault};
use crate::context::Context;
use crate::errors::CliError;
use crate::output::Output;

pub const MAX_STEPS: usize = 8;

/// The commands that continue from each unfinished step.
pub fn next_commands(step: &str) -> Vec<&'static str> {
    match step {
        "telegram_login" => vec!["bento login", "bento join CODE"],
        "create_vault" => vec!["bento vault create"],
        "join_vault" => vec![
            "bento join CODE",
            "bento pair request",
            "bento vault unlock --recovery-code CODE",
        ],
        _ => vec![],
    }
}

/// Display text of a value; a missing key reads as `None`.
fn display_str(value: Option<&Value>) -> String {
    value.map_or_else(|| "None".to_string(), crate::i18n::display_str)
}

fn interactive(ctx: &Context) -> bool {
    ctx.out.interactive() && !ctx.out.json_mode
}

fn choose_unlock(ctx: &mut Context) -> Result<String, CliError> {
    let t = ctx.t;
    ctx.out.line(&t.t("setup.locked_intro"));
    ctx.out.line(&t.t("setup.locked_option_code"));
    ctx.out.line(&t.t("setup.locked_option_request"));
    ctx.out.line(&t.t("setup.locked_option_recovery"));
    loop {
        let answer = ctx.out.prompt(&t.t("setup.locked_choice"), false)?.trim().to_string();
        if matches!(answer.as_str(), "1" | "2" | "3") {
            return Ok(answer);
        }
    }
}

fn items(value: &Value) -> Vec<Value> {
    value
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

async fn offer_backups(ctx: &mut Context) -> Result<Vec<Value>, CliError> {
    let t = ctx.t;
    let mut added: Vec<Value> = Vec::new();
    let api = match ctx.api().await {
        Ok(api) => api,
        Err(_) => return Ok(added),
    };
    let sources = match api.get("/backup/sources", None).await {
        Ok(data) => data,
        Err(_) => return Ok(added),
    };
    let existing: Vec<Value> = items(&sources)
        .iter()
        .map(|source| source.get("path").cloned().unwrap_or(Value::Null))
        .collect();
    let suggestions_doc = match api.get("/backup/suggestions", None).await {
        Ok(data) => data,
        Err(_) => return Ok(added),
    };
    let suggestions: Vec<Value> = items(&suggestions_doc)
        .into_iter()
        .filter(|item| !existing.contains(item.get("path").unwrap_or(&Value::Null)))
        .collect();
    if suggestions.is_empty() {
        return Ok(added);
    }
    ctx.out.line("");
    ctx.out.line(&t.t("setup.backup_intro"));
    for item in suggestions {
        let question = t.t_with(
            "setup.backup_question",
            &[
                ("label", display_str(item.get("label"))),
                ("path", display_str(item.get("path"))),
            ],
        );
        if ctx.out.confirm(&question, false)? {
            let body = json!({
                "path": item.get("path").cloned().unwrap_or(Value::Null),
                "label": item.get("label").cloned().unwrap_or(Value::Null),
            });
            match ctx.api().await?.post("/backup/sources", Some(body)).await {
                Ok(source) => added.push(source),
                Err(error) => {
                    let message = t.error_message(&error.code, &error.message, &error.details);
                    ctx.out.note(&message);
                }
            }
        }
    }
    Ok(added)
}

pub async fn setup(ctx: &mut Context) -> Result<i32, CliError> {
    let t = ctx.t;
    let phone = ctx.flag_str("phone");
    let code = ctx.flag_str("code");
    let no_backup = ctx.flag_bool("no_backup");
    let timeout = ctx.flag_f64("timeout");
    let target = ctx.target().await?;
    let health = ctx.api().await?.get("/health", None).await?;
    let mut done: Vec<String> = Vec::new();
    let mut document = Map::new();
    document.insert("target".into(), target.public());
    document.insert(
        "storage_backend".into(),
        health.get("storage_backend").cloned().unwrap_or(Value::Null),
    );
    if interactive(ctx) {
        ctx.out.line(&t.t("setup.welcome"));
        ctx.out.line(&t.t_with(
            "setup.target",
            &[
                ("kind", t.t(&format!("target.{}", target.kind))),
                ("url", target.url.clone()),
            ],
        ));
    }
    if health.get("storage_backend").and_then(Value::as_str) == Some("local") {
        let vault = ctx.api().await?.get("/vault", None).await?;
        document.insert("done".into(), json!(done));
        document.insert("step".into(), json!("local_only"));
        document.insert("complete".into(), json!(true));
        document.insert("next".into(), json!([]));
        document.insert("vault".into(), vault);
        ctx.out
            .result(&Value::Object(document), |out: &mut Output, _data: &Value| {
                let text = out.t.t("setup.local_only");
                out.line(&text);
            });
        return Ok(0);
    }

    let mut join_code: Option<String> = ctx.flag_str("join").filter(|value| !value.is_empty());
    let mut recovery_code: Option<String> = ctx.flag_str("recovery_code").filter(|value| !value.is_empty());
    let mut step = "ready".to_string();
    let mut vault: Map<String, Value> = Map::new();
    for _ in 0..MAX_STEPS {
        vault = obj(ctx.api().await?.get("/vault", None).await?);
        let state = display_str(vault.get("state"));
        if matches!(state.as_str(), "ready" | "bootstrapping" | "local_only") {
            step = "ready".to_string();
            break;
        }
        if state == "signed_out" {
            if let Some(code_value) = join_code.take() {
                join_flow(ctx, &code_value, true).await?;
                done.push("joined".into());
                continue;
            }
            if !interactive(ctx) && phone.as_deref().is_none_or(str::is_empty) {
                step = "telegram_login".to_string();
                break;
            }
            if interactive(ctx) {
                ctx.out.line(&t.t("setup.login_intro"));
            }
            login_flow(
                ctx,
                LoginFlowOptions {
                    phone: phone.clone(),
                    code: code.clone(),
                    password_stdin: false,
                    wait: true,
                    timeout,
                },
            )
            .await?;
            done.push("signed_in".into());
            continue;
        }
        if state == "no_vault" {
            if !interactive(ctx) {
                step = "create_vault".to_string();
                break;
            }
            ctx.out.line(&t.t("setup.no_vault_intro"));
            if !ctx.out.confirm(&t.t("setup.create_question"), true)? {
                step = "create_vault".to_string();
                break;
            }
            create_vault(ctx).await?;
            done.push("vault_created".into());
            continue;
        }
        if state == "locked" {
            if let Some(code_value) = join_code.take() {
                join_flow(ctx, &code_value, true).await?;
                done.push("joined".into());
                continue;
            }
            if let Some(recovery) = recovery_code.take() {
                unlock_vault(ctx, Some(recovery)).await?;
                done.push("unlocked".into());
                continue;
            }
            if !interactive(ctx) {
                step = "join_vault".to_string();
                break;
            }
            let choice = choose_unlock(ctx)?;
            if choice == "1" {
                let typed = ctx.out.prompt(&t.t("setup.code_prompt"), false)?.trim().to_string();
                join_code = if typed.is_empty() { None } else { Some(typed) };
            } else if choice == "2" {
                let pairing = obj(ctx.api().await?.post("/pairing/request", None).await?);
                ctx.out.note(&t.t("pair.request_sent"));
                follow_guest(ctx, pairing, true).await?;
                done.push("joined".into());
            } else {
                unlock_vault(ctx, None).await?;
                done.push("unlocked".into());
            }
            continue;
        }
        step = state;
        break;
    }

    let complete = step == "ready";
    document.insert("done".into(), json!(done));
    document.insert("step".into(), json!(step));
    document.insert("complete".into(), json!(complete));
    document.insert("next".into(), json!(next_commands(&step)));
    document.insert("vault".into(), Value::Object(vault));
    if complete && interactive(ctx) && !no_backup {
        let added = offer_backups(ctx).await?;
        document.insert("backup_added".into(), Value::Array(added));
    }
    ctx.out.result(&Value::Object(document), render);
    Ok(0)
}

fn render(out: &mut Output, data: &Value) {
    let t = out.t;
    if data.get("complete").and_then(Value::as_bool).unwrap_or(false) {
        out.line(&t.t("setup.ready"));
        out.line(&t.t("setup.ready_hint"));
        return;
    }
    out.line(&t.t(&format!("setup.step.{}", display_str(data.get("step")))));
    for command in data.get("next").and_then(Value::as_array).cloned().unwrap_or_default() {
        out.line(&format!("  {}", display_str(Some(&command))));
    }
}

pub fn commands() -> Vec<Command> {
    let value = |flag: &'static str, en: &'static str, es: &'static str, metavar: &'static str| {
        arg(
            &[flag],
            en,
            es,
            ArgOptions {
                metavar: Some(metavar),
                ..Default::default()
            },
        )
    };
    vec![Command {
        path: vec!["setup"],
        summary_en: "Guided setup: sign in, create or join your vault, backups",
        summary_es: "Configuración guiada: inicia sesión, crea o únete a tu bóveda, respaldos",
        runnable: true,
        args: vec![
            value(
                "--phone",
                "Sign in with this phone number instead of QR",
                "Inicia sesión con este teléfono en vez del QR",
                "NUMBER",
            ),
            value(
                "--code",
                "Telegram login code (with --phone)",
                "Código de Telegram (con --phone)",
                "CODE",
            ),
            value(
                "--join",
                "Pairing code from another device",
                "Código de vinculación de otro dispositivo",
                "CODE",
            ),
            value(
                "--recovery-code",
                "Unlock with the recovery code",
                "Desbloquea con el código de recuperación",
                "CODE",
            ),
            arg(
                &["--no-backup"],
                "Do not offer backup folders",
                "No ofrece carpetas para respaldar",
                ArgOptions {
                    action: Some("store_true"),
                    ..Default::default()
                },
            ),
        ],
        output: "SetupState",
        hidden: false,
        default_child: None,
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_commands_per_step() {
        assert_eq!(next_commands("telegram_login"), vec!["bento login", "bento join CODE"]);
        assert_eq!(next_commands("create_vault"), vec!["bento vault create"]);
        assert_eq!(next_commands("join_vault").len(), 3);
        assert!(next_commands("ready").is_empty());
    }

    #[test]
    fn setup_catalog_has_the_expected_flags() {
        let all = commands();
        let flags: Vec<&str> = all[0].args.iter().map(|item| item.flags[0]).collect();
        assert_eq!(
            flags,
            vec!["--phone", "--code", "--join", "--recovery-code", "--no-backup"]
        );
    }
}

//! Vault lifecycle and the recovery kit. A recovery code is printed only by the command that created it.

use serde_json::{Map, Value, json};

use crate::catalog::{ArgOptions, Command, arg};
use crate::commands::account::show_qr;
use crate::commands::common::obj;
use crate::commands::common::{date_text, require_value};
use crate::context::Context;
use crate::errors::CliError;
use crate::output::{Output, human_size};

/// Display text of a value; a missing key reads as `None`.
fn display_str(value: Option<&Value>) -> String {
    value.map_or_else(|| "None".to_string(), crate::i18n::display_str)
}

fn truthy(value: Option<&Value>) -> bool {
    value.is_some_and(crate::commands::common::truthy)
}

pub fn render_vault(out: &mut Output, vault: &Value) {
    let t = out.t;
    let usage = vault
        .get("usage")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut pairs: Vec<(String, Option<String>)> = vec![(
        t.t("vault.state"),
        Some(t.t(&format!("vault.state.{}", display_str(vault.get("state"))))),
    )];
    if truthy(vault.get("vault_id")) {
        let files = usage.get("files").cloned().unwrap_or(json!(0));
        let bytes = usage.get("bytes").and_then(Value::as_i64).unwrap_or(0);
        pairs.push((t.t("col.created"), Some(date_text(vault.get("created_at")))));
        pairs.push((
            t.t("status.devices"),
            match vault.get("devices_count") {
                None | Some(Value::Null) => None,
                other => Some(display_str(other)),
            },
        ));
        pairs.push((
            t.t("status.files"),
            Some(format!(
                "{} · {}",
                display_str(Some(&files)),
                human_size(Some(bytes), out.lang())
            )),
        ));
        pairs.push((
            t.t("vault.kit"),
            Some(if truthy(vault.get("recovery_kit_saved")) {
                t.t("vault.kit_saved")
            } else {
                t.t("vault.kit_missing")
            }),
        ));
    }
    out.fields(&pairs);
    if truthy(vault.get("recovery_kit_stale")) {
        out.line(&t.t("vault.kit_stale"));
    }
    if truthy(vault.get("reason")) {
        out.line(&t.t(&format!("vault.reason.{}", display_str(vault.get("reason")))));
    }
}

/// Prints the recovery code for the person who just created it (never in JSON mode: the document carries it).
pub fn show_recovery_code(ctx: &mut Context, code: &str, qr: Option<&Value>) {
    if ctx.out.json_mode {
        return;
    }
    let t = ctx.t;
    ctx.out.line("");
    ctx.out.line(&t.t("recovery.title"));
    ctx.out.line("");
    ctx.out.line(&format!("    {code}"));
    ctx.out.line("");
    ctx.out.line(&t.t("recovery.explain"));
    if ctx.out.interactive() {
        show_qr(
            ctx,
            qr.filter(|value| truthy(Some(value))),
            &t.t("recovery.qr_title"),
            None,
        );
    }
}

/// A recovery code compared the way the engine reads it: no separators, upper case, Crockford aliases.
fn normalized_code(code: &str) -> String {
    code.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            other => other,
        })
        .collect()
}

/// On a TTY, ask for the whole code back, as written down, to prove the kit was saved without mistakes.
pub async fn confirm_kit(ctx: &mut Context, code: &str) -> Result<Option<Map<String, Value>>, CliError> {
    if !ctx.out.interactive() || ctx.out.json_mode {
        return Ok(None);
    }
    let t = ctx.t;
    let expected = normalized_code(code);
    for _ in 0..3 {
        let answer = ctx.out.prompt(&t.t("recovery.confirm_prompt"), false)?;
        let answer = answer.trim();
        if answer.is_empty() {
            ctx.out.note(&t.t("recovery.confirm_later"));
            return Ok(None);
        }
        if normalized_code(answer) == expected {
            let confirmed = ctx
                .api()
                .await?
                .post("/vault/recovery-code/confirm", Some(json!({"recovery_code": answer})))
                .await?;
            return Ok(Some(obj(confirmed)));
        }
        ctx.out.note(&t.t("recovery.confirm_mismatch"));
    }
    ctx.out.note(&t.t("recovery.confirm_later"));
    Ok(None)
}

pub async fn create_vault(ctx: &mut Context) -> Result<Map<String, Value>, CliError> {
    let mut created = obj(ctx.api().await?.post("/vault", None).await?);
    let code = display_str(created.get("recovery_code"));
    let qr = created.get("recovery_qr").cloned();
    show_recovery_code(ctx, &code, qr.as_ref());
    if let Some(confirmed) = confirm_kit(ctx, &code).await? {
        created.insert("vault".to_string(), Value::Object(confirmed));
    }
    Ok(created)
}

pub async fn status(ctx: &mut Context) -> Result<i32, CliError> {
    let vault = ctx.api().await?.get("/vault", None).await?;
    ctx.out.result(&vault, render_vault);
    Ok(0)
}

pub async fn create(ctx: &mut Context) -> Result<i32, CliError> {
    let created = create_vault(ctx).await?;
    ctx.out
        .result(&Value::Object(created), |out: &mut Output, _data: &Value| {
            let text = out.t.t("vault.created");
            out.line(&text);
        });
    Ok(0)
}

pub async fn unlock_vault(ctx: &mut Context, code: Option<String>) -> Result<Map<String, Value>, CliError> {
    let value = require_value(ctx, code, "vault.recovery_prompt", "--recovery-code", true)?;
    let vault = ctx
        .api()
        .await?
        .post("/vault/unlock", Some(json!({"recovery_code": value.trim()})))
        .await?;
    Ok(obj(vault))
}

pub async fn unlock(ctx: &mut Context) -> Result<i32, CliError> {
    let code = ctx.flag_str("recovery_code");
    let vault = unlock_vault(ctx, code).await?;
    ctx.out.result(&Value::Object(vault), render_vault);
    Ok(0)
}

pub async fn rotate(ctx: &mut Context) -> Result<i32, CliError> {
    let question = ctx.t.t("recovery.confirm_rotate");
    ctx.require_confirmation("vault recovery rotate", &question)?;
    let data = obj(ctx.api().await?.post("/vault/recovery-code", None).await?);
    let code = display_str(data.get("recovery_code"));
    let qr = data.get("recovery_qr").cloned();
    show_recovery_code(ctx, &code, qr.as_ref());
    confirm_kit(ctx, &code).await?;
    ctx.out.result(&Value::Object(data), |out: &mut Output, _data: &Value| {
        let text = out.t.t("recovery.rotated");
        out.line(&text);
    });
    Ok(0)
}

pub async fn verify(ctx: &mut Context) -> Result<i32, CliError> {
    let code = ctx.flag_str("code").unwrap_or_default();
    let data = ctx
        .api()
        .await?
        .post(
            "/vault/recovery-code/verify",
            Some(json!({"recovery_code": code.trim()})),
        )
        .await?;
    let valid = truthy(data.get("valid"));
    ctx.out.result(&data, |out: &mut Output, doc: &Value| {
        let key = if truthy(doc.get("valid")) {
            "recovery.valid"
        } else {
            "recovery.invalid"
        };
        let text = out.t.t(key);
        out.line(&text);
    });
    Ok(if valid { 0 } else { 1 })
}

pub async fn confirm(ctx: &mut Context) -> Result<i32, CliError> {
    let code = ctx.flag_str("code").unwrap_or_default();
    let vault = ctx
        .api()
        .await?
        .post(
            "/vault/recovery-code/confirm",
            Some(json!({"recovery_code": code.trim()})),
        )
        .await?;
    ctx.out.result(&vault, |out: &mut Output, _doc: &Value| {
        let text = out.t.t("recovery.confirmed");
        out.line(&text);
    });
    Ok(0)
}

fn command(
    path: &[&'static str],
    summary_en: &'static str,
    summary_es: &'static str,
    runnable: bool,
    args: Vec<crate::catalog::Arg>,
    output: &'static str,
    default_child: Option<&'static str>,
) -> Command {
    Command {
        path: path.to_vec(),
        summary_en,
        summary_es,
        runnable,
        args,
        output,
        hidden: false,
        default_child,
    }
}

pub fn commands() -> Vec<Command> {
    vec![
        command(
            &["vault"],
            "Your encrypted cloud (vault)",
            "Tu nube cifrada (bóveda)",
            false,
            vec![],
            "Object",
            Some("status"),
        ),
        command(
            &["vault", "status"],
            "Vault state",
            "Estado de la bóveda",
            true,
            vec![],
            "VaultStatus",
            None,
        ),
        command(
            &["vault", "create"],
            "Create the vault (prints the recovery code once)",
            "Crea la bóveda (muestra el código de recuperación una vez)",
            true,
            vec![],
            "CreatedVault",
            None,
        ),
        command(
            &["vault", "unlock"],
            "Unlock this device with the recovery code",
            "Desbloquea este dispositivo con el código de recuperación",
            true,
            vec![arg(
                &["--recovery-code"],
                "Recovery code (prompted on a TTY)",
                "Código de recuperación (se pide en la terminal)",
                ArgOptions {
                    metavar: Some("CODE"),
                    ..Default::default()
                },
            )],
            "VaultStatus",
            None,
        ),
        command(
            &["vault", "recovery"],
            "Recovery kit",
            "Kit de recuperación",
            false,
            vec![],
            "Object",
            None,
        ),
        command(
            &["vault", "recovery", "rotate"],
            "Generate a new recovery code (old one stops working)",
            "Genera un código nuevo (el anterior deja de servir)",
            true,
            vec![],
            "RecoveryCode",
            None,
        ),
        command(
            &["vault", "recovery", "verify"],
            "Check a recovery code (exit 1 when invalid)",
            "Comprueba un código de recuperación (sale con 1 si no vale)",
            true,
            vec![arg(
                &["code"],
                "Recovery code",
                "Código de recuperación",
                ArgOptions {
                    metavar: Some("CODE"),
                    ..Default::default()
                },
            )],
            "RecoveryVerify",
            None,
        ),
        command(
            &["vault", "recovery", "confirm"],
            "Mark the kit as saved (type the whole code)",
            "Marca el kit como guardado (escribe el código completo)",
            true,
            vec![arg(
                &["code"],
                "Recovery code, as written in the kit",
                "Código de recuperación, tal como está en el kit",
                ArgOptions {
                    metavar: Some("CODE"),
                    ..Default::default()
                },
            )],
            "VaultStatus",
            None,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vault_group_defaults_to_status() {
        let all = commands();
        let group = all
            .iter()
            .find(|command| command.path == vec!["vault"])
            .expect("vault group");
        assert!(!group.runnable);
        assert_eq!(group.default_child, Some("status"));
        let recovery = all
            .iter()
            .find(|command| command.path == vec!["vault", "recovery"])
            .expect("recovery group");
        assert!(!recovery.runnable);
        assert_eq!(recovery.default_child, None);
    }

    #[test]
    fn codes_are_compared_without_separators_case_or_crockford_aliases() {
        assert_eq!(normalized_code("ab1o-cd34 ef5l"), "AB10CD34EF51");
        assert_eq!(normalized_code(" ABIO CD34-EF5L "), normalized_code("ab10-cd34-ef51"));
    }
}

//! Account: status, login (QR or phone), logout, whoami.

use std::time::{Duration, Instant};

use chrono::{DateTime, NaiveDateTime, Utc};
use serde_json::{Map, Value, json};

use crate::catalog::{ArgOptions, Command, arg};
use crate::commands::common::{field, get_truthy, map_of, obj, require_value, s, truthy};
use crate::context::Context;
use crate::errors::{CliError, EXIT_SETUP_REQUIRED, EXIT_UNREACHABLE, setup_next, usage};
use crate::i18n::display_str;
use crate::output::{Output, human_size};
use crate::qr::render_qr;

/// Seconds between QR login polls (0 in tests).
pub const POLL_SECONDS: f64 = if cfg!(test) { 0.0 } else { 2.0 };
pub const SETUP_STATES: [&str; 3] = ["signed_out", "no_vault", "locked"];

// Rendering -----------------------------------------------------------------------------------

/// QR on stdout for humans; on stderr (TTY only) in JSON mode so stdout stays one document.
pub fn show_qr(ctx: &mut Context, qr: Option<&Value>, title: &str, hint: Option<&str>) {
    let Some(qr) = qr.filter(|qr| truthy(qr)) else {
        return;
    };
    let to_stderr = ctx.out.json_mode;
    let tty = if to_stderr {
        ctx.out.stderr_tty()
    } else {
        ctx.out.stdout_tty()
    };
    if ctx.out.json_mode && !tty {
        return;
    }
    let no_color = ctx.environ.get("NO_COLOR").is_some_and(|value| !value.is_empty());
    let ansi = tty && !no_color;
    let mut text = format!("\n{title}\n\n{}\n\n", render_qr(Some(qr), ansi));
    if let Some(hint) = hint.filter(|hint| !hint.is_empty()) {
        text.push_str(hint);
        text.push('\n');
    }
    if to_stderr {
        ctx.out.write_stderr(&text);
    } else {
        ctx.out.write_stdout(&text);
    }
}

pub fn account_label(account: Option<&Value>) -> String {
    let Some(account) = account.filter(|account| truthy(account)) else {
        return "-".to_owned();
    };
    let mut name = get_truthy(account, "display_name").map(display_str).unwrap_or_default();
    if let Some(username) = get_truthy(account, "username") {
        name.push_str(&format!(" (@{})", display_str(username)));
    }
    if let Some(phone) = get_truthy(account, "phone_masked") {
        name.push_str(&format!("  {}", display_str(phone)));
    }
    let trimmed = name.trim();
    if trimmed.is_empty() {
        account.get("user_id").map_or_else(|| "None".to_owned(), display_str)
    } else {
        trimmed.to_owned()
    }
}

// Status --------------------------------------------------------------------------------------

async fn safe(ctx: &mut Context, path: &str) -> Result<Value, CliError> {
    let client = ctx.api().await?;
    match client.get(path, None).await {
        Ok(value) => Ok(value),
        Err(error) if error.exit_code == EXIT_UNREACHABLE => Err(error),
        Err(error) => Ok(json!({ "error": error.to_json().get("error").cloned().unwrap_or(Value::Null) })),
    }
}

/// Whether this instance still needs `bento setup`, and why.
pub fn setup_state(health: &Value, account: &Value, vault: &Value) -> Value {
    if health.get("storage_backend").and_then(Value::as_str) == Some("local") {
        return json!({"required": false, "reason": null, "next": null});
    }
    let account_error = account.get("error");
    if let Some(Value::Object(error)) = account_error {
        if error.get("code").and_then(Value::as_str) == Some("telegram_not_available") {
            return json!({
                "required": true,
                "reason": "telegram_not_available",
                "next": setup_next("telegram_not_available"),
            });
        }
    }
    let state = vault.get("state").and_then(Value::as_str);
    if let Some(state) = state.filter(|state| SETUP_STATES.contains(state)) {
        return json!({"required": true, "reason": state, "next": setup_next(state)});
    }
    json!({"required": false, "reason": null, "next": null})
}

pub async fn status(ctx: &mut Context) -> Result<i32, CliError> {
    let health = ctx.api().await?.get("/health", None).await?;
    let version = safe(ctx, "/version").await?;
    let local = health.get("storage_backend").and_then(Value::as_str) == Some("local");
    let account = if local {
        Value::Null
    } else {
        safe(ctx, "/account").await?
    };
    let vault = safe(ctx, "/vault").await?;
    let sync = safe(ctx, "/sync/status").await?;
    let activity = safe(ctx, "/activity").await?;
    let target = ctx.target().await?.public();
    let setup = setup_state(&health, &account, &vault);
    let required = setup.get("required").is_some_and(truthy);
    let document = Value::Object(map_of(vec![
        ("target", target),
        ("version", version),
        (
            "storage_backend",
            health.get("storage_backend").cloned().unwrap_or(Value::Null),
        ),
        ("account", account),
        ("vault", vault),
        ("sync", sync),
        ("activity", activity),
        ("setup", setup),
    ]));
    ctx.out.result(&document, render_status);
    Ok(if required { EXIT_SETUP_REQUIRED } else { 0 })
}

fn section(data: &Value, key: &str) -> Value {
    data.get(key)
        .filter(|value| truthy(value))
        .cloned()
        .unwrap_or_else(|| json!({}))
}

fn render_status(out: &mut Output, data: &Value) {
    let target = data.get("target").cloned().unwrap_or(Value::Null);
    let version = section(data, "version");
    let vault = section(data, "vault");
    let account = section(data, "account");
    let sync = section(data, "sync");
    let backend = data
        .get("storage_backend")
        .map_or_else(|| "None".to_owned(), display_str);
    let kind = target.get("kind").map(display_str).unwrap_or_default();
    let url = target.get("url").map(display_str).unwrap_or_default();
    let version_text = version.get("version").map_or_else(|| "?".to_owned(), display_str);
    let mut pairs: Vec<(String, Option<String>)> = vec![
        (
            out.t.t("status.target"),
            Some(format!(
                "{} · {url} · v{version_text}",
                out.t.t(&format!("target.{kind}"))
            )),
        ),
        (out.t.t("status.storage"), Some(out.t.t(&format!("storage.{backend}")))),
    ];
    if backend != "local" {
        let label = match get_truthy(&account, "error") {
            None => account_label(account.get("account")),
            Some(error) => {
                let code = error.get("code").map(display_str).unwrap_or_default();
                let message = error.get("message").map(display_str).unwrap_or_default();
                out.t.error_message(&code, &message, &Map::new())
            }
        };
        pairs.push((out.t.t("status.account"), Some(label)));
    }
    if get_truthy(&vault, "error").is_none() {
        let usage_info = section(&vault, "usage");
        let state = vault.get("state").map_or_else(|| "None".to_owned(), display_str);
        pairs.push((out.t.t("status.vault"), Some(out.t.t(&format!("vault.state.{state}")))));
        if state == "ready" {
            let files = usage_info.get("files").map_or_else(|| "0".to_owned(), display_str);
            let bytes = usage_info.get("bytes").and_then(Value::as_i64).or(Some(0));
            pairs.push((
                out.t.t("status.files"),
                Some(format!("{files} · {}", human_size(bytes, out.lang()))),
            ));
            pairs.push((out.t.t("status.devices"), field(vault.get("devices_count"))));
        }
    }
    if get_truthy(&sync, "error").is_none() {
        let state = sync.get("state").map_or_else(|| "None".to_owned(), display_str);
        pairs.push((out.t.t("status.sync"), Some(out.t.t(&format!("sync.state.{state}")))));
    }
    out.fields(&pairs);
    let activity = section(data, "activity");
    if truthy(&activity) && get_truthy(&activity, "error").is_none() {
        crate::commands::sync::render_activity(out, &activity);
    }
    let setup = data.get("setup").cloned().unwrap_or(Value::Null);
    if setup.get("required").is_some_and(truthy) {
        let reason = setup.get("reason").map_or_else(|| "None".to_owned(), display_str);
        let next = setup.get("next").map_or_else(|| "None".to_owned(), display_str);
        out.line("");
        let text = out.t.t(&format!("setup.reason.{reason}"));
        out.line(&text);
        let text = out.t.t_with("error.next", &[("command", next)]);
        out.line(&text);
    }
}

// Login ---------------------------------------------------------------------------------------

fn account_error(status: &Value) -> CliError {
    let error = section(status, "error");
    let code = get_truthy(&error, "code").map_or_else(|| "telegram_login_failed".to_owned(), display_str);
    let message = get_truthy(&error, "message").map_or_else(|| "Telegram sign-in failed".to_owned(), display_str);
    let details = error
        .get("details")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    CliError::new(&code, &message, details, None)
}

/// `datetime.fromisoformat` for the API's timestamps (naive values are taken as UTC).
pub fn parse_iso(text: &str) -> Option<DateTime<Utc>> {
    if let Ok(parsed) = DateTime::parse_from_rfc3339(text) {
        return Some(parsed.with_timezone(&Utc));
    }
    if let Ok(parsed) = chrono::DateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f%:z") {
        return Some(parsed.with_timezone(&Utc));
    }
    for format in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(parsed) = NaiveDateTime::parse_from_str(text, format) {
            return Some(parsed.and_utc());
        }
    }
    None
}

fn expired(status: &Value) -> bool {
    let Some(expires) = status.get("qr_expires_at").and_then(Value::as_str) else {
        return false;
    };
    parse_iso(expires).is_some_and(|expires| expires <= Utc::now())
}

async fn password(ctx: &mut Context, status: &Value, from_stdin: bool) -> Result<Value, CliError> {
    let password = if from_stdin {
        let line = ctx.out.read_stdin_line()?.unwrap_or_default();
        let password = line.trim_end_matches(['\r', '\n']).to_owned();
        if password.is_empty() {
            return Err(usage("--password-stdin received an empty line", Map::new()));
        }
        password
    } else {
        if let Some(hint) = get_truthy(status, "password_hint") {
            let text = ctx.t.t_with("login.password_hint", &[("hint", display_str(hint))]);
            ctx.out.note(&text);
        }
        require_value(ctx, None, "login.password_prompt", "--password-stdin", true)?
    };
    let result = ctx
        .api()
        .await?
        .post("/account/login/password", Some(json!({ "password": password })))
        .await?;
    Ok(Value::Object(obj(result)))
}

/// Keyword arguments of `login_flow`.
#[derive(Clone, Debug)]
pub struct LoginFlowOptions {
    pub phone: Option<String>,
    pub code: Option<String>,
    pub password_stdin: bool,
    pub wait: bool,
    pub timeout: Option<f64>,
}

impl Default for LoginFlowOptions {
    fn default() -> Self {
        Self {
            phone: None,
            code: None,
            password_stdin: false,
            wait: true,
            timeout: None,
        }
    }
}

fn step(status: &Value) -> Option<&str> {
    status.get("step").and_then(Value::as_str)
}

fn qr_event(status: &Value) -> Value {
    Value::Object(map_of(vec![
        ("qr_url", status.get("qr_url").cloned().unwrap_or(Value::Null)),
        (
            "qr_expires_at",
            status.get("qr_expires_at").cloned().unwrap_or(Value::Null),
        ),
    ]))
}

async fn get_account(ctx: &mut Context) -> Result<Value, CliError> {
    Ok(Value::Object(obj(ctx.api().await?.get("/account", None).await?)))
}

async fn post_account(ctx: &mut Context, path: &str, body: Option<Value>) -> Result<Value, CliError> {
    Ok(Value::Object(obj(ctx.api().await?.post(path, body).await?)))
}

pub async fn login_flow(ctx: &mut Context, options: LoginFlowOptions) -> Result<Map<String, Value>, CliError> {
    let LoginFlowOptions {
        phone,
        code,
        password_stdin,
        wait,
        timeout,
    } = options;
    let phone = phone.filter(|phone| !phone.is_empty());
    let code = code.filter(|code| !code.is_empty());
    let mut status = get_account(ctx).await?;
    if step(&status) == Some("authorized") {
        return Ok(obj(status));
    }
    if code.is_some() && step(&status) == Some("code_required") && phone.is_none() {
        status = post_account(ctx, "/account/login/code", Some(json!({ "code": code }))).await?;
    } else if let Some(phone) = phone {
        status = post_account(ctx, "/account/login/phone", Some(json!({ "phone": phone }))).await?;
        if step(&status) == Some("code_required") {
            let note = ctx.t.t("login.code_sent");
            ctx.out.note(&note);
            let entered = require_value(ctx, code, "login.code_prompt", "--code", false)?;
            status = post_account(ctx, "/account/login/code", Some(json!({ "code": entered.trim() }))).await?;
        }
    } else {
        // Resume a QR login that is still valid (e.g. after `login --no-wait`) instead of replacing it.
        let resumable =
            step(&status) == Some("qr_pending") && get_truthy(&status, "qr_url").is_some() && !expired(&status);
        if !resumable {
            status = post_account(ctx, "/account/login/qr", None).await?;
        }
        ctx.out.event("login_qr", qr_event(&status));
        let title = ctx.t.t("login.qr_title");
        let hint = ctx.t.t("login.qr_hint");
        let qr = status.get("qr").cloned();
        show_qr(ctx, qr.as_ref(), &title, Some(&hint));
        if !wait {
            return Ok(obj(status));
        }
        let deadline = Instant::now() + Duration::from_secs_f64(timeout.unwrap_or(300.0).max(0.0));
        let mut shown = status.get("qr_url").cloned().unwrap_or(Value::Null);
        while step(&status) == Some("qr_pending") {
            if Instant::now() >= deadline {
                return Err(CliError::new(
                    "telegram_login_expired",
                    "The QR login timed out",
                    map_of(vec![("next", s("bento login"))]),
                    None,
                ));
            }
            tokio::time::sleep(Duration::from_secs_f64(POLL_SECONDS)).await;
            status = get_account(ctx).await?;
            if step(&status) == Some("qr_pending") && (expired(&status) || get_truthy(&status, "qr_url").is_none()) {
                status = post_account(ctx, "/account/login/qr", None).await?;
            }
            let current = status.get("qr_url").cloned().unwrap_or(Value::Null);
            if step(&status) == Some("qr_pending") && current != shown {
                shown = current;
                ctx.out.event("login_qr", qr_event(&status));
                let title = ctx.t.t("login.qr_refreshed");
                let qr = status.get("qr").cloned();
                show_qr(ctx, qr.as_ref(), &title, None);
            }
            if step(&status) == Some("signed_out") {
                status = post_account(ctx, "/account/login/qr", None).await?;
            }
        }
    }
    if step(&status) == Some("password_required") {
        status = password(ctx, &status.clone(), password_stdin).await?;
    }
    if step(&status) == Some("failed")
        || (get_truthy(&status, "error").is_some() && step(&status) != Some("authorized"))
    {
        return Err(account_error(&status));
    }
    if step(&status) == Some("code_required") {
        return Err(CliError::new(
            "telegram_code_required",
            "Telegram is waiting for the login code",
            map_of(vec![("next", s("bento login --code CODE"))]),
            Some(EXIT_SETUP_REQUIRED),
        ));
    }
    if step(&status) == Some("password_required") {
        return Err(CliError::new(
            "telegram_password_required",
            "Telegram needs the 2FA password",
            map_of(vec![("next", s("bento login --password-stdin"))]),
            Some(EXIT_SETUP_REQUIRED),
        ));
    }
    Ok(obj(status))
}

pub async fn login(ctx: &mut Context) -> Result<i32, CliError> {
    let password_stdin = ctx.flag_bool("password_stdin");
    if password_stdin && ctx.out.stdin_tty() {
        let note = ctx.t.t("login.password_stdin_tty");
        ctx.out.note(&note);
    }
    let options = LoginFlowOptions {
        phone: ctx.flag_str("phone"),
        code: ctx.flag_str("code"),
        password_stdin,
        wait: !ctx.flag_bool("no_wait"),
        timeout: ctx.flag_f64("timeout"),
    };
    let status = Value::Object(login_flow(ctx, options).await?);
    ctx.out.result(&status, render_login);
    Ok(0)
}

fn render_login(out: &mut Output, status: &Value) {
    let text = if step(status) == Some("authorized") {
        out.t
            .t_with("login.done", &[("account", account_label(status.get("account")))])
    } else {
        let step = status.get("step").map_or_else(|| "None".to_owned(), display_str);
        out.t.t_with("login.pending", &[("step", step)])
    };
    out.line(&text);
}

pub async fn logout(ctx: &mut Context) -> Result<i32, CliError> {
    let question = ctx.t.t("logout.confirm");
    ctx.require_confirmation("logout", &question)?;
    let status = ctx.api().await?.post("/account/logout", None).await?;
    ctx.out.result(&status, |out, _| {
        let text = out.t.t("logout.done");
        out.line(&text);
    });
    Ok(0)
}

pub async fn whoami(ctx: &mut Context) -> Result<i32, CliError> {
    let status = ctx.api().await?.get("/account", None).await?;
    if step(&status) != Some("authorized") || get_truthy(&status, "account").is_none() {
        return Err(CliError::new(
            "signed_out",
            "This Bento is not signed in to Telegram",
            Map::new(),
            None,
        ));
    }
    let account = status.get("account").cloned().unwrap_or(Value::Null);
    ctx.out.result(&account, |out, account| {
        let text = account_label(Some(account));
        out.line(&text);
    });
    Ok(0)
}

pub fn commands() -> Vec<Command> {
    let flag = |action: Option<&'static str>, metavar: Option<&'static str>| ArgOptions {
        action,
        metavar,
        ..Default::default()
    };
    vec![
        Command {
            path: vec!["status"],
            summary_en: "One-screen summary (exit 6 when setup is required)",
            summary_es: "Resumen en una pantalla (sale con 6 si falta configurar)",
            runnable: true,
            args: vec![],
            output: "Status",
            hidden: false,
            default_child: None,
        },
        Command {
            path: vec!["login"],
            summary_en: "Sign in to Telegram (QR by default, or --phone)",
            summary_es: "Inicia sesión en Telegram (QR por defecto, o --phone)",
            runnable: true,
            args: vec![
                arg(
                    &["--phone"],
                    "Phone number with country code",
                    "Teléfono con código de país",
                    flag(None, Some("NUMBER")),
                ),
                arg(
                    &["--code"],
                    "Login code Telegram sent you",
                    "Código que te envió Telegram",
                    flag(None, Some("CODE")),
                ),
                arg(
                    &["--password-stdin"],
                    "Read the 2FA password from stdin",
                    "Lee la contraseña 2FA de stdin",
                    flag(Some("store_true"), None),
                ),
                arg(
                    &["--no-wait"],
                    "Start the QR login and return it",
                    "Inicia el QR y lo devuelve sin esperar",
                    flag(Some("store_true"), None),
                ),
            ],
            output: "AccountStatus",
            hidden: false,
            default_child: None,
        },
        Command {
            path: vec!["logout"],
            summary_en: "Sign out of Telegram (keeps the local library)",
            summary_es: "Cierra la sesión de Telegram (conserva la biblioteca local)",
            runnable: true,
            args: vec![],
            output: "AccountStatus",
            hidden: false,
            default_child: None,
        },
        Command {
            path: vec!["whoami"],
            summary_en: "The signed-in Telegram account",
            summary_es: "La cuenta de Telegram conectada",
            runnable: true,
            args: vec![],
            output: "TelegramAccount",
            hidden: false,
            default_child: None,
        },
    ]
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::commands::test_support::{FakeApi, Responder};

    #[test]
    fn account_labels() {
        assert_eq!(account_label(None), "-");
        let account = json!({"user_id": 1, "display_name": "Ana", "username": "ana", "phone_masked": "+57 ••• 12"});
        assert_eq!(account_label(Some(&account)), "Ana (@ana)  +57 ••• 12");
        assert_eq!(account_label(Some(&json!({"user_id": 7, "display_name": ""}))), "7");
    }

    #[test]
    fn setup_state_reasons() {
        let telegram = json!({"storage_backend": "telegram"});
        assert_eq!(
            setup_state(
                &json!({"storage_backend": "local"}),
                &Value::Null,
                &json!({"state": "no_vault"})
            )["required"],
            json!(false)
        );
        assert_eq!(
            setup_state(&telegram, &Value::Null, &json!({"state": "locked"})),
            json!({"required": true, "reason": "locked", "next": "bento join CODE"})
        );
        assert_eq!(
            setup_state(
                &telegram,
                &json!({"error": {"code": "telegram_not_available"}}),
                &json!({})
            )["next"],
            json!("bento doctor")
        );
        assert_eq!(
            setup_state(&telegram, &json!({}), &json!({"state": "ready"}))["required"],
            json!(false)
        );
    }

    #[test]
    fn expiry_parsing() {
        assert!(expired(&json!({"qr_expires_at": "2000-01-01T00:00:00+00:00"})));
        assert!(!expired(&json!({"qr_expires_at": "2999-01-01T00:00:00+00:00"})));
        assert!(!expired(&json!({"qr_expires_at": "garbage"})));
        assert!(!expired(&json!({})));
    }

    pub(crate) fn status_api(api: &FakeApi, vault_state: &str, account_step: &str) {
        api.on(
            "GET",
            "/health",
            vec![json!({"status": "ok", "storage_backend": "telegram", "telegram_configured": true}).into()],
        );
        api.on(
            "GET",
            "/version",
            vec![json!({"name": "Bento", "version": "0.3.0", "environment": "local"}).into()],
        );
        let account = if account_step == "authorized" {
            json!({"user_id": 1, "display_name": "Ana", "username": "ana", "phone_masked": "+57 ••• 12", "premium": false})
        } else {
            Value::Null
        };
        api.on(
            "GET",
            "/account",
            vec![
                json!({
                    "step": account_step, "account": account, "qr_url": null, "qr": null,
                    "qr_expires_at": null, "password_hint": null, "error": null
                })
                .into(),
            ],
        );
        api.on(
            "GET",
            "/vault",
            vec![
                json!({
                    "state": vault_state, "vault_id": null, "created_at": null, "recovery_kit_saved": false,
                    "devices_count": 1, "usage": {"files": 0, "bytes": 0}, "other_vaults": 0
                })
                .into(),
            ],
        );
        api.on(
            "GET",
            "/sync/status",
            vec![
                json!({
                    "state": "idle", "pending_ops": 0, "last_push_at": null, "last_pull_at": null,
                    "bootstrap": null, "waiting_until": null, "error": null
                })
                .into(),
            ],
        );
        api.on(
            "GET",
            "/activity",
            vec![json!({"summary": "up_to_date", "uploads": {}, "downloads": {}, "attention": []}).into()],
        );
    }

    fn account_doc(step: &str, extra: Value) -> Responder {
        let mut base = json!({
            "step": step, "account": null, "qr_url": null, "qr": null,
            "qr_expires_at": null, "password_hint": null, "error": null
        });
        if let (Some(base), Some(extra)) = (base.as_object_mut(), extra.as_object()) {
            for (key, value) in extra {
                base.insert(key.clone(), value.clone());
            }
        }
        base.into()
    }

    fn ana() -> Value {
        json!({"user_id": 1, "display_name": "Ana", "username": null, "phone_masked": null, "premium": false})
    }

    #[tokio::test]
    async fn status_exits_6_when_setup_is_required() {
        for (state, next) in [
            ("no_vault", "bento setup"),
            ("locked", "bento join CODE"),
            ("signed_out", "bento setup"),
        ] {
            let api = FakeApi::start().await;
            status_api(&api, state, "authorized");
            let result = api.cli(&["status", "--json"], "").await;
            assert_eq!(result.code, 6, "{}", result.stderr);
            assert_eq!(
                result.json()["setup"],
                json!({"required": true, "reason": state, "next": next})
            );
            let human = api.cli(&["status", "--lang", "es"], "").await;
            assert_eq!(human.code, 6);
            assert!(human.stdout.contains("Siguiente paso"), "{}", human.stdout);
        }
    }

    #[tokio::test]
    async fn status_ready() {
        let api = FakeApi::start().await;
        status_api(&api, "ready", "authorized");
        let result = api.cli(&["status", "--lang", "en"], "").await;
        assert_eq!(result.code, 0, "{}", result.stderr);
        assert!(result.stdout.contains("Ana (@ana)"));
        assert!(result.stdout.contains("Everything is up to date."));
    }

    #[tokio::test]
    async fn qr_login_refreshes_an_expired_code_and_waits() {
        let qr = json!({"size": 1, "rows": ["1"]});
        let api = FakeApi::start().await;
        api.on(
            "GET",
            "/account",
            vec![
                account_doc("signed_out", json!({})),
                account_doc(
                    "qr_pending",
                    json!({"qr_url": "tg://login?token=a", "qr": qr, "qr_expires_at": "2000-01-01T00:00:00+00:00"}),
                ),
                account_doc("authorized", json!({"account": ana()})),
            ],
        );
        api.on(
            "POST",
            "/account/login/qr",
            vec![
                account_doc(
                    "qr_pending",
                    json!({"qr_url": "tg://login?token=a", "qr": qr, "qr_expires_at": "2999-01-01T00:00:00+00:00"}),
                ),
                account_doc(
                    "qr_pending",
                    json!({"qr_url": "tg://login?token=b", "qr": qr, "qr_expires_at": "2999-01-01T00:00:00+00:00"}),
                ),
            ],
        );
        let result = api.cli(&["login", "--json"], "").await;
        assert_eq!(result.code, 0, "{}", result.stderr);
        assert_eq!(result.json()["step"], json!("authorized"));
        assert_eq!(api.calls("POST", "/account/login/qr").len(), 2);
    }

    #[tokio::test]
    async fn phone_login_with_code_and_password_from_stdin() {
        let api = FakeApi::start().await;
        api.on("GET", "/account", vec![account_doc("signed_out", json!({}))]);
        api.on(
            "POST",
            "/account/login/phone",
            vec![account_doc("code_required", json!({}))],
        );
        api.on(
            "POST",
            "/account/login/code",
            vec![account_doc("password_required", json!({"password_hint": "gato"}))],
        );
        api.on(
            "POST",
            "/account/login/password",
            vec![account_doc("authorized", json!({"account": ana()}))],
        );
        let result = api
            .cli(
                &[
                    "login",
                    "--phone",
                    "+573001112233",
                    "--code",
                    "12345",
                    "--password-stdin",
                    "--json",
                ],
                "hunter2\n",
            )
            .await;
        assert_eq!(result.code, 0, "{}", result.stderr);
        assert_eq!(
            api.calls("POST", "/account/login/password")[0].json(),
            json!({"password": "hunter2"})
        );
        assert!(!format!("{}{}", result.stdout, result.stderr).contains("hunter2"));
    }

    #[tokio::test]
    async fn phone_login_without_code_off_a_tty_is_a_usage_error() {
        let api = FakeApi::start().await;
        api.on("GET", "/account", vec![account_doc("signed_out", json!({}))]);
        api.on(
            "POST",
            "/account/login/phone",
            vec![account_doc("code_required", json!({}))],
        );
        let result = api.cli(&["login", "--phone", "+573001112233", "--json"], "").await;
        assert_eq!(result.code, 2);
        assert_eq!(result.error()["details"]["flag"], json!("--code"));
        let resume = FakeApi::start().await;
        resume.on("GET", "/account", vec![account_doc("code_required", json!({}))]);
        resume.on(
            "POST",
            "/account/login/code",
            vec![account_doc("authorized", json!({"account": ana()}))],
        );
        assert_eq!(resume.cli(&["login", "--code", "12345", "--json"], "").await.code, 0);
    }

    #[tokio::test]
    async fn login_failure_maps_the_error() {
        let api = FakeApi::start().await;
        api.on("GET", "/account", vec![account_doc("signed_out", json!({}))]);
        api.on(
            "POST",
            "/account/login/phone",
            vec![account_doc("code_required", json!({}))],
        );
        api.on(
            "POST",
            "/account/login/code",
            vec![account_doc(
                "failed",
                json!({"error": {"code": "telegram_code_invalid", "message": "bad", "details": {}}}),
            )],
        );
        let result = api.cli(&["login", "--phone", "+1", "--code", "1", "--json"], "").await;
        assert_eq!(result.error()["code"], json!("telegram_code_invalid"));
    }

    #[tokio::test]
    async fn logout_needs_yes_off_a_tty() {
        let api = FakeApi::start().await;
        let result = api.cli(&["logout", "--json"], "").await;
        assert_eq!(result.code, 2);
        assert_eq!(result.error()["code"], json!("confirmation_required"));
        assert!(
            api.requests()
                .iter()
                .all(|request| request.method != "POST" && request.method != "DELETE")
        );
    }
}

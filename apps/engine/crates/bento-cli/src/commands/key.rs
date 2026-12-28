//! The device key of this profile: optional passphrase for installs without an OS keychain (issue #155).
//!
//! Only local files change here; the API is never called, so a stopped daemon stays stopped.

use std::collections::HashMap;
use std::io::IsTerminal;
use std::path::Path;

use serde_json::{Map, Value, json};
use zeroize::Zeroizing;

use bento_adapters::security::key_passphrase::{
    self, KEY_LOCKED, KEY_PASSPHRASE_ENV, KEY_PASSPHRASE_INVALID, check_new_passphrase, configured_passphrase,
    is_sealed, seal_wrapping_key, unseal_to_file, unseal_wrapping_key,
};
use bento_adapters::security::key_store::WRAPPING_KEY_FILE;
use bento_domain::errors::DomainError;

use crate::catalog::Command;
use crate::context::Context;
use crate::errors::{CliError, EXIT_SETUP_REQUIRED, EXIT_USAGE};
use crate::i18n::Translator;
use crate::output::{Output, read_secret_line};

const ATTEMPTS: usize = 3;

pub fn domain_error(error: DomainError) -> CliError {
    let mut details = error.details.clone();
    let exit = match error.code.as_str() {
        KEY_LOCKED => {
            details.insert("next".to_owned(), Value::from("bento daemon start"));
            Some(EXIT_SETUP_REQUIRED)
        }
        KEY_PASSPHRASE_INVALID | "key_passphrase_too_short" => Some(EXIT_USAGE),
        _ => None,
    };
    CliError::new(&error.code, &error.message, details, exit)
}

/// `protected` (sealed with a passphrase), `file` (plain key next to the data) or `none` yet.
pub fn key_state(data_dir: &Path) -> &'static str {
    if is_sealed(data_dir) {
        "protected"
    } else if data_dir.join(WRAPPING_KEY_FILE).exists() {
        "file"
    } else {
        "none"
    }
}

/// The passphrase a daemon about to start needs: the configured one (this process moved it out of its own
/// environment, so the daemon must get it explicitly), or one asked on the terminal.
///
/// `Ok(None)`: the key is not sealed. Without a passphrase or a terminal it fails with `key_locked`.
pub fn passphrase_for_start(
    data_dir: &Path,
    environ: &HashMap<String, String>,
    t: &Translator,
) -> Result<Option<Zeroizing<String>>, CliError> {
    if !is_sealed(data_dir) {
        return Ok(None);
    }
    if let Some(configured) = configured_passphrase(environ).map_err(domain_error)? {
        return Ok(Some(configured));
    }
    if !(std::io::stdin().is_terminal() && std::io::stderr().is_terminal()) {
        return Err(domain_error(key_passphrase::locked()));
    }
    for _ in 0..ATTEMPTS {
        eprint!("{} ", t.t("key.passphrase_prompt"));
        let typed = Zeroizing::new(read_secret_line().map_err(|_| domain_error(key_passphrase::locked()))?);
        if typed.is_empty() {
            break;
        }
        match unseal_wrapping_key(data_dir, &typed) {
            Ok(_) => return Ok(Some(typed)),
            Err(error) if error.code == KEY_PASSPHRASE_INVALID => eprintln!("{}", t.t("key.passphrase_wrong")),
            Err(error) => return Err(domain_error(error)),
        }
    }
    Err(domain_error(key_passphrase::locked()))
}

fn ask(out: &mut Output, key: &str) -> Result<Zeroizing<String>, CliError> {
    let question = out.t.t(key);
    Ok(Zeroizing::new(out.prompt(&question, true)?))
}

fn require_terminal(out: &Output) -> Result<(), CliError> {
    if out.interactive() && !out.json_mode {
        return Ok(());
    }
    Err(CliError::new(
        "interactive_required",
        "Type the passphrase in a terminal",
        Map::new(),
        Some(EXIT_USAGE),
    ))
}

/// The current passphrase: from the environment when set there, else asked (up to three tries).
fn current_passphrase(ctx: &mut Context, data_dir: &Path) -> Result<Zeroizing<String>, CliError> {
    if let Some(configured) = configured_passphrase(&ctx.environ).map_err(domain_error)? {
        return Ok(configured);
    }
    require_terminal(&ctx.out)?;
    for _ in 0..ATTEMPTS {
        let typed = ask(&mut ctx.out, "key.passphrase_current")?;
        match unseal_wrapping_key(data_dir, &typed) {
            Ok(_) => return Ok(typed),
            Err(error) if error.code == KEY_PASSPHRASE_INVALID => {
                let text = ctx.t.t("key.passphrase_wrong");
                ctx.out.note(&text);
            }
            Err(error) => return Err(domain_error(error)),
        }
    }
    Err(domain_error(DomainError::simple(
        KEY_PASSPHRASE_INVALID,
        "The passphrase does not open the device key",
    )))
}

/// Asks for a new passphrase twice; the caller has checked for a terminal.
fn new_passphrase(out: &mut Output) -> Result<Zeroizing<String>, CliError> {
    for _ in 0..ATTEMPTS {
        let first = ask(out, "key.passphrase_new")?;
        if let Err(error) = check_new_passphrase(&first) {
            let text = out.t.t("key.passphrase_short");
            out.note(&text);
            if first.is_empty() {
                return Err(domain_error(error));
            }
            continue;
        }
        let second = ask(out, "key.passphrase_repeat")?;
        if *first == *second {
            return Ok(first);
        }
        let text = out.t.t("key.passphrase_differ");
        out.note(&text);
    }
    Err(CliError::new(
        "key_passphrase_not_set",
        "No passphrase was set",
        Map::new(),
        Some(EXIT_USAGE),
    ))
}

/// Protect (or change the passphrase of) the device key; shared with `bento setup --passphrase`.
pub fn protect_key(ctx: &mut Context) -> Result<Value, CliError> {
    let data_dir = ctx.profile.data_dir();
    require_terminal(&ctx.out)?;
    let current = if is_sealed(&data_dir) {
        Some(current_passphrase(ctx, &data_dir)?)
    } else {
        None
    };
    let passphrase = new_passphrase(&mut ctx.out)?;
    seal_wrapping_key(&data_dir, current.as_deref().map(String::as_str), &passphrase).map_err(domain_error)?;
    Ok(json!({"state": key_state(&data_dir), "data_dir": data_dir.to_string_lossy()}))
}

pub async fn status(ctx: &mut Context) -> Result<i32, CliError> {
    let data_dir = ctx.profile.data_dir();
    let state = key_state(&data_dir);
    let document = json!({"state": state, "data_dir": data_dir.to_string_lossy()});
    ctx.out.result(&document, |out: &mut Output, doc: &Value| {
        let state = doc.get("state").and_then(Value::as_str).unwrap_or("none");
        let text = out.t.t(&format!("key.state.{state}"));
        out.line(&text);
    });
    Ok(0)
}

pub async fn protect(ctx: &mut Context) -> Result<i32, CliError> {
    let document = protect_key(ctx)?;
    ctx.out.result(&document, |out: &mut Output, _doc: &Value| {
        let text = out.t.t("key.protected");
        out.line(&text);
    });
    Ok(0)
}

pub async fn unprotect(ctx: &mut Context) -> Result<i32, CliError> {
    let data_dir = ctx.profile.data_dir();
    if !is_sealed(&data_dir) {
        let document = json!({"state": key_state(&data_dir), "data_dir": data_dir.to_string_lossy()});
        ctx.out.result(&document, |out: &mut Output, _doc: &Value| {
            let text = out.t.t("key.state.file");
            out.line(&text);
        });
        return Ok(0);
    }
    let passphrase = current_passphrase(ctx, &data_dir)?;
    unseal_to_file(&data_dir, &passphrase).map_err(domain_error)?;
    let document = json!({"state": key_state(&data_dir), "data_dir": data_dir.to_string_lossy()});
    ctx.out.result(&document, |out: &mut Output, _doc: &Value| {
        let text = out.t.t("key.unprotected");
        out.line(&text);
    });
    Ok(0)
}

fn command(
    path: &[&'static str],
    summary_en: &'static str,
    summary_es: &'static str,
    runnable: bool,
    default_child: Option<&'static str>,
) -> Command {
    Command {
        path: path.to_vec(),
        summary_en,
        summary_es,
        runnable,
        args: Vec::new(),
        output: "Object",
        hidden: false,
        default_child,
    }
}

pub fn commands() -> Vec<Command> {
    vec![
        command(
            &["key"],
            "The device key of this profile",
            "La clave de este equipo",
            false,
            Some("status"),
        ),
        command(
            &["key", "status"],
            "Show whether the device key is protected by a passphrase",
            "Muestra si la clave del equipo está protegida con una contraseña",
            true,
            None,
        ),
        command(
            &["key", "protect"],
            "Protect the device key with a passphrase, or change it",
            "Protege la clave del equipo con una contraseña, o la cambia",
            true,
            None,
        ),
        command(
            &["key", "unprotect"],
            "Remove the passphrase; the key goes back to a file next to the data",
            "Quita la contraseña; la clave vuelve a un archivo junto a los datos",
            true,
            None,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_state_follows_the_files() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(key_state(tmp.path()), "none");
        std::fs::create_dir_all(tmp.path().join("secure")).unwrap();
        std::fs::write(tmp.path().join(WRAPPING_KEY_FILE), "x").unwrap();
        assert_eq!(key_state(tmp.path()), "file");
        std::fs::write(tmp.path().join(key_passphrase::WRAPPING_KEY_SEALED_FILE), "{}").unwrap();
        assert_eq!(key_state(tmp.path()), "protected");
    }

    #[test]
    fn a_sealed_key_without_a_terminal_or_passphrase_is_locked() {
        let tmp = tempfile::tempdir().unwrap();
        seal_wrapping_key(tmp.path(), None, "long enough").unwrap();
        let t = Translator::new("en");
        // `cargo test` runs without a terminal on stdin.
        if !std::io::stdin().is_terminal() {
            assert_eq!(
                passphrase_for_start(tmp.path(), &HashMap::new(), &t).unwrap_err().code,
                KEY_LOCKED
            );
        }
        let env = HashMap::from([(KEY_PASSPHRASE_ENV.to_owned(), "long enough".to_owned())]);
        assert_eq!(
            passphrase_for_start(tmp.path(), &env, &t).unwrap().unwrap().as_str(),
            "long enough"
        );
        let other = tempfile::tempdir().unwrap();
        assert!(
            passphrase_for_start(other.path(), &HashMap::new(), &t)
                .unwrap()
                .is_none()
        );
    }
}

//! Port of `bento/interfaces/cli/commands/agent.py`.
//!
//! Agent helpers: command catalog, the packaged agent guide, and a raw authenticated API call.

use serde_json::{Map, Value, json};

use crate::app::cli_version;
use crate::catalog::{ArgOptions, Command, arg, catalog_document};
use crate::client::{decode_json, unreachable};
use crate::commands::backup::expand_user;
use crate::commands::common::{list, map_of, s};
use crate::context::Context;
use crate::errors::{CliError, usage};
use crate::i18n::py_str;
use crate::output::Output;

pub const METHODS: [&str; 5] = ["GET", "POST", "PATCH", "PUT", "DELETE"];

/// The packaged agent guide (`bento/interfaces/cli/guide.md`, shared with the Python CLI until it is removed).
const GUIDE: &str = include_str!("../../../../../api/src/bento/interfaces/cli/guide.md");

/// Handler of `bento commands` (the module's `commands()` is its catalog, like every command module).
pub async fn commands_handler(ctx: &mut Context) -> Result<i32, CliError> {
    let document = catalog_document(cli_version());
    ctx.out.result(&document, |out, doc| {
        let commands = list(doc, "commands");
        let name_of = |command: &Value| command.get("name").map(py_str).unwrap_or_default();
        let width = commands
            .iter()
            .map(|command| name_of(command).chars().count())
            .max()
            .unwrap_or(0);
        for command in &commands {
            let name = name_of(command);
            let padding = " ".repeat(width.saturating_sub(name.chars().count()));
            let description = command.get("description").map(py_str).unwrap_or_default();
            out.line(&format!("{name}{padding}  {description}"));
        }
    });
    Ok(0)
}

pub fn guide_text() -> &'static str {
    GUIDE
}

pub async fn guide(ctx: &mut Context) -> Result<i32, CliError> {
    let text = guide_text();
    if ctx.out.json_mode {
        ctx.out.result_raw(&json!({"format": "markdown", "guide": text}));
    } else if text.ends_with('\n') {
        ctx.out.write_stdout(text);
    } else {
        ctx.out.write_stdout(&format!("{text}\n"));
    }
    Ok(0)
}

fn body(value: Option<&str>) -> Result<Option<Value>, CliError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let raw = match value.strip_prefix('@') {
        Some(path) => std::fs::read_to_string(expand_user(path)).map_err(|error| {
            usage(
                "--data must be JSON (or @file with JSON)",
                map_of(vec![("reason", s(error.kind().to_string()))]),
            )
        })?,
        None => value.to_owned(),
    };
    serde_json::from_str(&raw)
        .map(Some)
        .map_err(|_| usage("--data must be JSON (or @file with JSON)", Map::new()))
}

fn query(values: &[String]) -> Result<Map<String, Value>, CliError> {
    let mut params = Map::new();
    for item in values {
        match item.split_once('=') {
            Some((key, value)) if !key.is_empty() => {
                params.insert(key.to_owned(), s(value));
            }
            _ => return Err(usage("Use --query KEY=VALUE", map_of(vec![("value", s(item.clone()))]))),
        }
    }
    Ok(params)
}

pub async fn api(ctx: &mut Context) -> Result<i32, CliError> {
    let method = ctx.flag_str("method").unwrap_or_default().to_uppercase();
    if !METHODS.contains(&method.as_str()) {
        return Err(usage(
            "Unsupported method",
            map_of(vec![("method", s(method)), ("allowed", json!(METHODS))]),
        ));
    }
    let raw_path = ctx.flag_str("path").unwrap_or_default();
    let path = if raw_path.starts_with('/') {
        raw_path
    } else {
        format!("/{raw_path}")
    };
    let data = ctx.flag_str("data");
    let request_body = body(data.as_deref())?;
    let verbose = ctx.flag_bool("verbose");
    let client = ctx.api().await?;
    if verbose {
        // The bearer token is never shown.
        let shown = if path.starts_with("/api") {
            path.clone()
        } else {
            format!("/api{path}")
        };
        let has_token = ctx.target().await?.token.is_some_and(|token| !token.is_empty());
        ctx.out
            .write_stderr(&format!("> {method} {}{shown}\n", client.base_url));
        ctx.out.write_stderr(if has_token {
            "> Authorization: Bearer [redacted]\n"
        } else {
            ""
        });
        ctx.out.write_stderr("> X-Bento-Client: web\n");
    }
    let params = query(&ctx.flag_list("query"))?;
    let params = if params.is_empty() {
        None
    } else {
        Some(Value::Object(params))
    };
    let response = client.send(&method, &path, params, request_body, None, true).await?;
    let status = response.status().as_u16();
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_owned();
    if verbose {
        ctx.out.write_stderr(&format!("< {status} {content_type}\n"));
    }
    let content = response
        .bytes()
        .await
        .map_err(|_| unreachable(&client.base_url, Some("ReadError")))?;
    if content_type.contains("json") || content.is_empty() {
        let value = if content.is_empty() {
            Value::Null
        } else {
            decode_json(&content)
        };
        ctx.out.json(&value);
    } else {
        ctx.out.write_stdout_bytes(&content);
    }
    Ok(0)
}

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            path: vec!["commands"],
            summary_en: "Command catalog (use --json)",
            summary_es: "Catálogo de comandos (usa --json)",
            runnable: true,
            args: vec![],
            output: "CommandCatalog",
            hidden: false,
            default_child: None,
        },
        Command {
            path: vec!["guide"],
            summary_en: "Guide for AI agents organizing files with Bento",
            summary_es: "Guía para agentes de IA que organizan archivos con Bento",
            runnable: true,
            args: vec![],
            output: "markdown",
            hidden: false,
            default_child: None,
        },
        Command {
            path: vec!["api"],
            summary_en: "Authenticated raw call to the local API (escape hatch)",
            summary_es: "Llamada directa y autenticada a la API local",
            runnable: true,
            args: vec![
                arg(
                    &["method"],
                    "HTTP method",
                    "Método HTTP",
                    ArgOptions {
                        metavar: Some("METHOD"),
                        ..Default::default()
                    },
                ),
                arg(
                    &["path"],
                    "Path under /api (e.g. /drive/items)",
                    "Ruta bajo /api (p. ej. /drive/items)",
                    ArgOptions {
                        metavar: Some("PATH"),
                        ..Default::default()
                    },
                ),
                arg(
                    &["--data"],
                    "JSON body or @file",
                    "Cuerpo JSON o @archivo",
                    ArgOptions {
                        metavar: Some("JSON"),
                        ..Default::default()
                    },
                ),
                arg(
                    &["--query"],
                    "Query parameter (repeatable)",
                    "Parámetro de consulta (repetible)",
                    ArgOptions {
                        action: Some("append"),
                        metavar: Some("K=V"),
                        ..Default::default()
                    },
                ),
                arg(
                    &["--verbose"],
                    "Show the request on stderr (token redacted)",
                    "Muestra la petición en stderr (sin el token)",
                    ArgOptions {
                        action: Some("store_true"),
                        ..Default::default()
                    },
                ),
            ],
            output: "ApiResponse",
            hidden: false,
            default_child: None,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::test_support::FakeApi;

    #[test]
    fn query_pairs_and_errors() {
        let params = query(&["limit=5".to_owned(), "q=a=b".to_owned()]).unwrap();
        assert_eq!(Value::Object(params), json!({"limit": "5", "q": "a=b"}));
        assert_eq!(query(&["nope".to_owned()]).unwrap_err().code, "usage_error");
        assert_eq!(query(&["=x".to_owned()]).unwrap_err().code, "usage_error");
    }

    #[test]
    fn body_parses_json_and_files() {
        assert_eq!(body(None).unwrap(), None);
        assert_eq!(body(Some("{\"a\": 1}")).unwrap(), Some(json!({"a": 1})));
        assert_eq!(body(Some("not json")).unwrap_err().exit_code, 2);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("body.json");
        std::fs::write(&file, "[1, 2]").unwrap();
        assert_eq!(
            body(Some(&format!("@{}", file.display()))).unwrap(),
            Some(json!([1, 2]))
        );
    }

    #[test]
    fn guide_is_packaged() {
        assert!(guide_text().contains("bento"));
    }

    #[tokio::test]
    async fn requests_carry_token_and_client_header_and_verbose_redacts() {
        let api = FakeApi::start().await;
        api.on(
            "GET",
            "/drive/items",
            vec![json!({"items": [], "next_cursor": null, "breadcrumbs": []}).into()],
        );
        let result = api
            .cli_env(
                &[
                    "api",
                    "GET",
                    "/drive/items",
                    "--query",
                    "limit=5",
                    "--verbose",
                    "--json",
                ],
                "",
                &[("BENTO_API_TOKEN", "s3cr3t-token-value")],
            )
            .await;
        assert_eq!(result.code, 0, "{}", result.stderr);
        let request = &api.requests()[0];
        assert_eq!(request.headers["authorization"], "Bearer s3cr3t-token-value");
        assert_eq!(request.headers["x-bento-client"], "web");
        assert!(request.headers["user-agent"].starts_with("bento-cli/"));
        assert_eq!(request.param("limit").as_deref(), Some("5"));
        assert!(!result.stderr.contains("s3cr3t") && result.stderr.contains("[redacted]"));
    }

    #[tokio::test]
    async fn guide_json_document() {
        let api = FakeApi::start().await;
        let result = api.cli(&["guide", "--json"], "").await;
        assert_eq!(result.code, 0, "{}", result.stderr);
        assert_eq!(result.json()["format"], json!("markdown"));
        assert!(api.requests().is_empty());
    }

    #[tokio::test]
    async fn unsupported_method_is_a_usage_error() {
        let api = FakeApi::start().await;
        let result = api.cli(&["api", "TRACE", "/x", "--json"], "").await;
        assert_eq!(result.code, 2);
        assert_eq!(result.error()["details"]["allowed"], json!(METHODS));
    }
}

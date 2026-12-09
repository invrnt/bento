//! List, get, set (validated by the server first), schema.

use serde_json::{Map, Value, json};

use crate::catalog::{ArgOptions, Command, arg};
use crate::commands::common::obj;
use crate::context::Context;
use crate::errors::{CliError, usage};
use crate::output::Output;

const TRUE_WORDS: [&str; 6] = ["1", "true", "yes", "on", "si", "sí"];
const FALSE_WORDS: [&str; 4] = ["0", "false", "no", "off"];

/// Display text of a value; a missing key reads as `None`.
fn display_str(value: Option<&Value>) -> String {
    value.map_or_else(|| "None".to_string(), crate::i18n::display_str)
}

fn truthy(value: Option<&Value>) -> bool {
    value.is_some_and(crate::commands::common::truthy)
}

fn details(pairs: &[(&str, Value)]) -> Map<String, Value> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.clone()))
        .collect()
}

fn display(entry: &Value) -> String {
    if entry.get("configured").is_some() {
        return if truthy(entry.get("configured")) {
            "•••".to_string()
        } else {
            "-".to_string()
        };
    }
    match entry.get("value") {
        None | Some(Value::Null) => "-".to_string(),
        Some(Value::String(text)) if text.is_empty() => "-".to_string(),
        other => display_str(other),
    }
}

pub async fn ls(ctx: &mut Context) -> Result<i32, CliError> {
    let data = ctx.api().await?.get("/settings/values", None).await?;
    ctx.out.result(&data, |out: &mut Output, doc: &Value| {
        let t = out.t;
        // serde_json maps iterate in key order.
        let values = doc
            .get("values")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut keys: Vec<&String> = values.keys().collect();
        keys.sort();
        let rows: Vec<Vec<String>> = keys
            .into_iter()
            .map(|key| {
                let entry = &values[key];
                vec![
                    key.clone(),
                    display(entry),
                    entry
                        .get("source")
                        .map(|value| display_str(Some(value)))
                        .unwrap_or_default(),
                    if truthy(entry.get("locked")) {
                        t.t("yes")
                    } else {
                        String::new()
                    },
                ]
            })
            .collect();
        out.table(
            &[t.t("col.key"), t.t("col.value"), t.t("col.source"), t.t("col.locked")],
            &rows,
            None,
        );
    });
    Ok(0)
}

pub async fn get(ctx: &mut Context) -> Result<i32, CliError> {
    let key = ctx.flag_str("key").unwrap_or_default();
    let data = ctx.api().await?.get("/settings/values", None).await?;
    let Some(entry) = data
        .get("values")
        .and_then(|values| values.get(&key))
        .filter(|entry| !entry.is_null())
    else {
        return Err(CliError::new(
            "setting_not_found",
            "Unknown setting",
            details(&[("key", json!(key))]),
            None,
        ));
    };
    let mut document = Map::new();
    document.insert("key".into(), json!(key));
    for (name, value) in obj(entry.clone()) {
        document.insert(name, value);
    }
    document.insert("revision".into(), data.get("revision").cloned().unwrap_or(Value::Null));
    ctx.out
        .result(&Value::Object(document), |out: &mut Output, doc: &Value| {
            out.line(&display(doc))
        });
    Ok(0)
}

/// Integer literals accept surrounding whitespace, `_` separators and a sign.
fn parse_int_text(text: &str) -> Option<i64> {
    let cleaned: String = text.chars().filter(|c| *c != '_').collect();
    if cleaned.is_empty() || cleaned.starts_with('_') || text.contains("__") || text.ends_with('_') {
        return None;
    }
    cleaned.parse::<i64>().ok()
}

fn parse_float_text(text: &str) -> Option<f64> {
    match text.to_lowercase().as_str() {
        "inf" | "+inf" | "infinity" | "+infinity" => return Some(f64::INFINITY),
        "-inf" | "-infinity" => return Some(f64::NEG_INFINITY),
        "nan" | "+nan" | "-nan" => return Some(f64::NAN),
        _ => {}
    }
    if text.contains("__") || text.starts_with('_') || text.ends_with('_') {
        return None;
    }
    text.replace('_', "").parse::<f64>().ok()
}

pub fn coerce(raw: &str, field: &Value) -> Result<Value, CliError> {
    let kind = field.get("type").and_then(Value::as_str);
    let text = raw.trim();
    let key = field.get("key").cloned().unwrap_or(Value::Null);
    match kind {
        Some("boolean") => {
            let lower = text.to_lowercase();
            if TRUE_WORDS.contains(&lower.as_str()) {
                return Ok(json!(true));
            }
            if FALSE_WORDS.contains(&lower.as_str()) {
                return Ok(json!(false));
            }
            Err(usage(
                "Expected true/false",
                details(&[("key", key), ("value", json!(raw))]),
            ))
        }
        Some("integer") => parse_int_text(text)
            .map(|value| json!(value))
            .ok_or_else(|| usage("Expected an integer", details(&[("key", key), ("value", json!(raw))]))),
        Some("number") => match parse_float_text(text) {
            Some(value) if value.is_finite() => Ok(json!(value)),
            // JSON cannot carry inf/nan; the server would reject it anyway.
            Some(_) | None => Err(usage(
                "Expected a number",
                details(&[("key", key), ("value", json!(raw))]),
            )),
        },
        _ => Ok(json!(raw)),
    }
}

pub fn parse_assignments(values: &[String], schema: &Value) -> Result<Map<String, Value>, CliError> {
    let fields: Map<String, Value> = schema
        .get("fields")
        .and_then(Value::as_array)
        .map(|fields| {
            fields
                .iter()
                .filter_map(|field| field.get("key").map(|key| (display_str(Some(key)), field.clone())))
                .collect()
        })
        .unwrap_or_default();
    let mut parsed = Map::new();
    for item in values {
        let (key, raw) = match item.split_once('=') {
            Some((key, raw)) => (key.trim(), raw),
            None => ("", ""),
        };
        if !item.contains('=') || key.is_empty() {
            return Err(usage("Use KEY=VALUE", details(&[("value", json!(item))])));
        }
        let Some(field) = fields.get(key) else {
            return Err(CliError::new(
                "setting_not_found",
                "Unknown setting",
                details(&[("key", json!(key))]),
                None,
            ));
        };
        if truthy(field.get("secret")) {
            return Err(usage(
                "Secrets cannot be set from the CLI",
                details(&[("key", json!(key))]),
            ));
        }
        parsed.insert(key.to_string(), coerce(raw, field)?);
    }
    Ok(parsed)
}

pub async fn set_values(ctx: &mut Context) -> Result<i32, CliError> {
    let assignments = ctx.flag_list("assignments");
    let api = ctx.api().await?;
    let schema = api.get("/settings/schema", None).await?;
    let values = parse_assignments(&assignments, &schema)?;
    let validation = api.post("/settings/validate", Some(json!({"values": values}))).await?;
    if !validation.get("valid").and_then(Value::as_bool).unwrap_or(false) {
        let errors = match validation.get("errors") {
            Some(Value::Array(items)) if !items.is_empty() => Value::Array(items.clone()),
            _ => json!([]),
        };
        return Err(CliError::new(
            "validation_failed",
            "The settings are not valid",
            details(&[("errors", errors)]),
            Some(2),
        ));
    }
    let current = api.get("/settings/values", None).await?;
    let revision = current.get("revision").cloned().unwrap_or(json!(0));
    let data = api
        .patch(
            "/settings/values",
            Some(json!({"values": values, "revision": revision})),
        )
        .await?;
    let mut changed: Vec<String> = values.keys().cloned().collect();
    changed.sort();
    let warnings = match validation.get("warnings") {
        Some(Value::Array(items)) if !items.is_empty() => Value::Array(items.clone()),
        _ => json!([]),
    };
    let mut document = obj(data);
    document.insert("changed".into(), json!(changed));
    document.insert("warnings".into(), warnings);
    ctx.out
        .result(&Value::Object(document), |out: &mut Output, doc: &Value| {
            let t = out.t;
            let changed: Vec<String> = doc
                .get("changed")
                .and_then(Value::as_array)
                .map(|keys| keys.iter().map(|key| display_str(Some(key))).collect())
                .unwrap_or_default();
            out.line(&t.t_with("settings.saved", &[("keys", changed.join(", "))]));
            let services: Vec<String> = doc
                .get("restart_plan")
                .and_then(|plan| plan.get("services"))
                .and_then(Value::as_array)
                .map(|items| items.iter().map(|item| display_str(Some(item))).collect())
                .unwrap_or_default();
            if !services.is_empty() {
                out.line(&t.t_with("settings.restart", &[("services", services.join(", "))]));
            }
            for warning in doc
                .get("warnings")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
            {
                out.line(&format!(
                    "! {}: {}",
                    display_str(warning.get("key")),
                    display_str(warning.get("message"))
                ));
            }
        });
    Ok(0)
}

pub async fn schema(ctx: &mut Context) -> Result<i32, CliError> {
    let data = ctx.api().await?.get("/settings/schema", None).await?;
    ctx.out.result(&data, |out: &mut Output, doc: &Value| {
        let t = out.t;
        let rows: Vec<Vec<String>> = doc
            .get("fields")
            .and_then(Value::as_array)
            .map(|fields| {
                fields
                    .iter()
                    .filter(|field| field.get("editable").and_then(Value::as_bool).unwrap_or(true))
                    .map(|field| {
                        let default = match field.get("default") {
                            None | Some(Value::Null) => String::new(),
                            other => display_str(other),
                        };
                        let choices: Vec<String> = field
                            .get("constraints")
                            .and_then(|constraints| constraints.get("choices"))
                            .and_then(Value::as_array)
                            .map(|items| items.iter().map(|item| display_str(Some(item))).collect())
                            .unwrap_or_default();
                        vec![
                            display_str(field.get("key")),
                            display_str(field.get("type")),
                            default,
                            choices.join(","),
                        ]
                    })
                    .collect()
            })
            .unwrap_or_default();
        out.table(
            &[t.t("col.key"), t.t("col.type"), t.t("col.default"), t.t("col.choices")],
            &rows,
            None,
        );
    });
    Ok(0)
}

pub fn commands() -> Vec<Command> {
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
    vec![
        Command {
            path: vec!["settings"],
            summary_en: "Bento settings",
            summary_es: "Configuración de Bento",
            runnable: false,
            args: vec![],
            output: "Object",
            hidden: false,
            default_child: Some("ls"),
        },
        command(
            &["settings", "ls"],
            "Show effective settings",
            "Muestra la configuración efectiva",
            vec![],
            "SettingsValues",
        ),
        command(
            &["settings", "get"],
            "Show one setting",
            "Muestra un ajuste",
            vec![arg(
                &["key"],
                "Setting key",
                "Clave",
                ArgOptions {
                    metavar: Some("KEY"),
                    ..Default::default()
                },
            )],
            "SettingValue",
        ),
        command(
            &["settings", "set"],
            "Change settings (validated first)",
            "Cambia ajustes (se validan antes)",
            vec![arg(
                &["assignments"],
                "KEY=VALUE pairs",
                "Pares CLAVE=VALOR",
                ArgOptions {
                    nargs: Some("+"),
                    metavar: Some("KEY=VALUE"),
                    ..Default::default()
                },
            )],
            "SettingsValues",
        ),
        command(
            &["settings", "schema"],
            "Editable settings and their types",
            "Ajustes editables y sus tipos",
            vec![],
            "SettingsSchema",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema_doc() -> Value {
        json!({"fields": [
            {"key": "ocr_enabled", "type": "boolean"},
            {"key": "worker_concurrency", "type": "integer"},
            {"key": "ratio", "type": "number"},
            {"key": "relay_url", "type": "string"},
            {"key": "api_token", "type": "string", "secret": true},
        ]})
    }

    #[test]
    fn coerces_by_schema_type() {
        let parsed = parse_assignments(
            &[
                "ocr_enabled=sí".to_string(),
                "worker_concurrency= 2 ".to_string(),
                "ratio=0.5".to_string(),
                "relay_url=https://relay.bento.example/a=b".to_string(),
            ],
            &schema_doc(),
        )
        .unwrap();
        assert_eq!(parsed.get("ocr_enabled"), Some(&json!(true)));
        assert_eq!(parsed.get("worker_concurrency"), Some(&json!(2)));
        assert_eq!(parsed.get("ratio"), Some(&json!(0.5)));
        assert_eq!(parsed.get("relay_url"), Some(&json!("https://relay.bento.example/a=b")));
    }

    #[test]
    fn bad_values_are_usage_errors() {
        let error = parse_assignments(&["ocr_enabled=maybe".to_string()], &schema_doc()).unwrap_err();
        assert_eq!(error.code, "usage_error");
        assert_eq!(error.exit_code, 2);
        let error = parse_assignments(&["worker_concurrency=two".to_string()], &schema_doc()).unwrap_err();
        assert_eq!(error.message, "Expected an integer");
        let error = parse_assignments(&["noequals".to_string()], &schema_doc()).unwrap_err();
        assert_eq!(error.message, "Use KEY=VALUE");
        let error = parse_assignments(&["=x".to_string()], &schema_doc()).unwrap_err();
        assert_eq!(error.message, "Use KEY=VALUE");
    }

    #[test]
    fn unknown_and_secret_keys_are_refused() {
        let error = parse_assignments(&["nope=1".to_string()], &schema_doc()).unwrap_err();
        assert_eq!(error.code, "setting_not_found");
        assert_eq!(error.exit_code, 3);
        let error = parse_assignments(&["api_token=x".to_string()], &schema_doc()).unwrap_err();
        assert_eq!(error.message, "Secrets cannot be set from the CLI");
    }

    #[test]
    fn display_hides_configured_secrets() {
        assert_eq!(display(&json!({"configured": true})), "•••");
        assert_eq!(display(&json!({"configured": false})), "-");
        assert_eq!(display(&json!({"value": ""})), "-");
        assert_eq!(display(&json!({"value": 3})), "3");
        assert_eq!(display(&json!({"value": true})), "True");
    }

    #[test]
    fn int_text_rules() {
        assert_eq!(parse_int_text("1_000"), Some(1000));
        assert_eq!(parse_int_text("-3"), Some(-3));
        assert_eq!(parse_int_text("1__0"), None);
        assert_eq!(parse_int_text("1.5"), None);
    }
}

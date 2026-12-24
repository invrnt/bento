//! Command metadata: the single source for the clap parser, `bento commands --json`, and shell completion.
//!
//! `ArgOptions` uses the argparse vocabulary (`action`, `nargs`, `choices`, `type`,
//! `metavar`, `default`, `required`, `dest`) so the command tables stay declarative; `app.rs` turns them into clap.

use serde_json::{Map, Value, json};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ArgOptions {
    /// `store_true` | `store_false` | `append` | `count` (None: store one value).
    pub action: Option<&'static str>,
    /// `?` | `*` | `+`
    pub nargs: Option<&'static str>,
    pub choices: Option<Vec<&'static str>>,
    pub required: bool,
    pub metavar: Option<&'static str>,
    pub default: Option<Value>,
    /// `int` | `float` (None: string).
    pub type_: Option<&'static str>,
    pub dest: Option<&'static str>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Arg {
    pub flags: Vec<&'static str>,
    pub help_en: &'static str,
    pub help_es: &'static str,
    pub options: ArgOptions,
}

impl Arg {
    pub fn positional(&self) -> bool {
        !self.flags.first().is_some_and(|flag| flag.starts_with('-'))
    }

    pub fn takes_value(&self) -> bool {
        !matches!(
            self.options.action,
            Some("store_true" | "store_false" | "count" | "help" | "version")
        )
    }

    /// The namespace key, like argparse: explicit `dest`, the positional name, else the first long flag
    /// (or the first short one) without dashes, `-` → `_`.
    pub fn dest(&self) -> String {
        if let Some(dest) = self.options.dest {
            return dest.to_string();
        }
        if self.positional() {
            return self.flags.first().copied().unwrap_or_default().replace('-', "_");
        }
        let flag = self
            .flags
            .iter()
            .find(|flag| flag.starts_with("--"))
            .or_else(|| self.flags.first())
            .copied()
            .unwrap_or_default();
        flag.trim_start_matches('-').replace('-', "_")
    }

    pub fn help(&self, lang: &str) -> &'static str {
        if lang == "es" { self.help_es } else { self.help_en }
    }

    pub fn describe(&self) -> Value {
        let positional = self.positional();
        let name = if positional {
            self.flags.first().copied().unwrap_or_default()
        } else {
            self.flags.last().copied().unwrap_or_default()
        };
        let mut data = Map::new();
        data.insert("name".into(), json!(name));
        data.insert("kind".into(), json!(if positional { "positional" } else { "flag" }));
        data.insert("flags".into(), if positional { json!([]) } else { json!(self.flags) });
        data.insert("takes_value".into(), json!(self.takes_value()));
        data.insert("description".into(), json!(self.help_en));
        let nargs = self.options.nargs;
        if let Some(nargs) = nargs {
            data.insert("nargs".into(), json!(nargs));
        }
        if let Some(choices) = &self.options.choices {
            data.insert("choices".into(), json!(choices));
        }
        if self.options.required || (positional && !matches!(nargs, Some("?" | "*"))) {
            data.insert("required".into(), json!(true));
        }
        if self.options.action == Some("append") || matches!(nargs, Some("*" | "+")) {
            data.insert("repeatable".into(), json!(true));
        }
        Value::Object(data)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Command {
    pub path: Vec<&'static str>,
    pub summary_en: &'static str,
    pub summary_es: &'static str,
    /// Whether the command is runnable; the handler itself is found by `commands::dispatch`.
    pub runnable: bool,
    pub args: Vec<Arg>,
    pub output: &'static str,
    pub hidden: bool,
    /// A group run without a subcommand behaves like this child (e.g. `bento devices` = `bento devices ls`).
    pub default_child: Option<&'static str>,
}

impl Default for Command {
    fn default() -> Self {
        Self {
            path: Vec::new(),
            summary_en: "",
            summary_es: "",
            runnable: false,
            args: Vec::new(),
            output: "Object",
            hidden: false,
            default_child: None,
        }
    }
}

impl Command {
    pub fn name(&self) -> String {
        self.path.join(" ")
    }

    pub fn summary(&self, lang: &str) -> &'static str {
        if lang == "es" { self.summary_es } else { self.summary_en }
    }

    pub fn describe(&self) -> Value {
        let mut data = Map::new();
        data.insert("name".into(), json!(self.name()));
        data.insert("path".into(), json!(self.path));
        data.insert("description".into(), json!(self.summary_en));
        data.insert(
            "args".into(),
            Value::Array(self.args.iter().map(Arg::describe).collect()),
        );
        data.insert("output".into(), json!(self.output));
        data.insert("runnable".into(), json!(self.runnable));
        if let Some(child) = self.default_child {
            data.insert("default_subcommand".into(), json!(child));
        }
        // `--space` parses everywhere; only these commands take it.
        if crate::commands::space_scope::accepts_space(&self.name()) {
            data.insert("accepts_space".into(), json!(true));
        }
        Value::Object(data)
    }
}

pub fn arg(flags: &[&'static str], en: &'static str, es: &'static str, options: ArgOptions) -> Arg {
    Arg {
        flags: flags.to_vec(),
        help_en: en,
        help_es: es,
        options,
    }
}

fn store_true() -> ArgOptions {
    ArgOptions {
        action: Some("store_true"),
        ..ArgOptions::default()
    }
}

/// The global flags.
pub fn global_args() -> Vec<Arg> {
    vec![
        arg(
            &["--json"],
            "Print exactly one JSON document on stdout",
            "Imprime un único documento JSON en stdout",
            store_true(),
        ),
        arg(
            &["--profile"],
            "CLI profile (default: default)",
            "Perfil de la CLI (por defecto: default)",
            ArgOptions {
                metavar: Some("NAME"),
                ..ArgOptions::default()
            },
        ),
        arg(
            &["--target"],
            "Which Bento to use",
            "Qué Bento usar",
            ArgOptions {
                choices: Some(vec!["auto", "desktop", "daemon"]),
                ..ArgOptions::default()
            },
        ),
        arg(
            &["--api-url"],
            "Use this API URL as-is (with BENTO_API_TOKEN)",
            "Usa esta URL de API tal cual (con BENTO_API_TOKEN)",
            ArgOptions {
                metavar: Some("URL"),
                ..ArgOptions::default()
            },
        ),
        arg(
            &["--no-start"],
            "Never start the daemon automatically",
            "No iniciar el daemon automáticamente",
            store_true(),
        ),
        arg(
            &["-y", "--yes"],
            "Confirm irreversible actions",
            "Confirma acciones irreversibles",
            store_true(),
        ),
        arg(
            &["-q", "--quiet"],
            "Less human output",
            "Menos salida para humanos",
            store_true(),
        ),
        arg(
            &["--timeout"],
            "Seconds to wait for the API / long operations",
            "Segundos de espera para la API / operaciones largas",
            ArgOptions {
                type_: Some("float"),
                metavar: Some("SECONDS"),
                ..ArgOptions::default()
            },
        ),
        arg(
            &["--lang"],
            "Output language",
            "Idioma de la salida",
            ArgOptions {
                choices: Some(vec!["es", "en"]),
                ..ArgOptions::default()
            },
        ),
        arg(
            &["--space"],
            "Space to work in: a shared space's name or id, or personal (default: personal)",
            "Espacio en el que trabajar: nombre o id de un espacio compartido, o personal (por defecto: personal)",
            ArgOptions {
                metavar: Some("SPACE"),
                ..ArgOptions::default()
            },
        ),
    ]
}

pub fn all_commands() -> &'static [Command] {
    crate::commands::registry()
}

pub fn find(path: &[&str]) -> Option<&'static Command> {
    all_commands().iter().find(|command| command.path.as_slice() == path)
}

pub fn catalog_document(version: &str) -> Value {
    json!({
        "name": "bento",
        "version": version,
        "global_flags": global_args().iter().map(Arg::describe).collect::<Vec<_>>(),
        "exit_codes": {
            "0": "success",
            "1": "unexpected error",
            "2": "usage error / confirmation needed",
            "3": "not found",
            "4": "conflict (path_ambiguous, *_conflict)",
            "5": "Bento not reachable",
            "6": "setup required (error.details.next names the command)",
            "7": "partial failure (per-item results in the JSON)",
            "8": "waiting on Telegram (details.retry_after_seconds)",
            "130": "interrupted",
        },
        "commands": all_commands().iter().filter(|c| !c.hidden).map(Command::describe).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dest_follows_argparse() {
        assert_eq!(arg(&["-y", "--yes"], "", "", ArgOptions::default()).dest(), "yes");
        assert_eq!(arg(&["--api-url"], "", "", ArgOptions::default()).dest(), "api_url");
        assert_eq!(arg(&["local"], "", "", ArgOptions::default()).dest(), "local");
        let explicit = arg(
            &["--from"],
            "",
            "",
            ArgOptions {
                dest: Some("date_from"),
                ..ArgOptions::default()
            },
        );
        assert_eq!(explicit.dest(), "date_from");
    }

    #[test]
    fn describe_shapes() {
        let positional = arg(
            &["paths"],
            "Paths",
            "Rutas",
            ArgOptions {
                nargs: Some("+"),
                ..ArgOptions::default()
            },
        );
        let described = positional.describe();
        assert_eq!(described["kind"], "positional");
        assert_eq!(described["required"], true);
        assert_eq!(described["repeatable"], true);
        assert_eq!(described["flags"], json!([]));
        let flag = &global_args()[5];
        let described = flag.describe();
        assert_eq!(described["name"], "--yes");
        assert_eq!(described["takes_value"], false);
        assert_eq!(described["flags"], json!(["-y", "--yes"]));
        let target = global_args()[2].describe();
        assert_eq!(target["choices"], json!(["auto", "desktop", "daemon"]));
    }
}

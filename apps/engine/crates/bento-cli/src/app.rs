//! Global flags, parser construction from the catalog (clap builder), dispatch, and exit codes.
//!
//! The command tree is data (`catalog.rs` + `commands::registry()`), so the parser is built with clap's builder
//! API from that data; `bento commands --json` and shell completion read the same catalog. Parsed values become an
//! argparse-like namespace (`serde_json::Map` keyed by `dest`) that handlers read through `Context::flag_*`.

use std::collections::HashMap;
use std::path::PathBuf;

use clap::builder::PossibleValuesParser;
use clap::error::ErrorKind;
use clap::{ArgAction, ArgMatches};
use serde_json::{Map, Value, json};

use crate::catalog::{Arg, Command, all_commands, global_args};
use crate::context::{Context, resolve_profile};
use crate::errors::{CliError, EXIT_INTERRUPTED, EXIT_USAGE};
use crate::i18n::{Translator, detect_lang};
use crate::output::{Output, Streams};
use crate::profiles::{cli_home, is_valid_profile_name};
use crate::target::{HealthCheck, StartDaemon};

/// The CLI version: the app version from the repository `VERSION` file.
pub fn cli_version() -> &'static str {
    bento_domain::APP_VERSION
}

/// Injection points for tests and embedders (stdout, stderr, stdin, environment, transport and the daemon
/// starter).
#[derive(Default)]
pub struct RunOptions {
    pub streams: Option<Streams>,
    pub environ: Option<HashMap<String, String>>,
    pub start_daemon: Option<StartDaemon>,
    pub check: Option<HealthCheck>,
}

fn leak(text: String) -> &'static str {
    // clap (without its `string` feature) takes `&'static str` ids and names; the CLI parses once per process.
    Box::leak(text.into_boxed_str())
}

// Parser ----------------------------------------------------------------------------------------

fn value_kind(item: &Arg) -> &'static str {
    if item.options.choices.is_some() {
        return "str";
    }
    match item.options.type_ {
        Some("int") => "int",
        Some("float") => "float",
        _ => "str",
    }
}

fn is_multi(item: &Arg) -> bool {
    item.options.action == Some("append") || matches!(item.options.nargs, Some("*" | "+"))
}

fn clap_arg(item: &Arg, lang: &str, global: bool) -> clap::Arg {
    let dest = leak(item.dest());
    let mut built = clap::Arg::new(dest).help(item.help(lang));
    if item.positional() {
        let metavar = item.options.metavar.unwrap_or(dest);
        built = built.value_name(metavar);
        built = match item.options.nargs {
            Some("?") => built.required(false).num_args(1).action(ArgAction::Set),
            Some("*") => built.required(false).num_args(0..).action(ArgAction::Append),
            Some("+") => built.required(true).num_args(1..).action(ArgAction::Append),
            _ => built.required(true).num_args(1).action(ArgAction::Set),
        };
    } else {
        let mut long_set = false;
        let mut short_set = false;
        for flag in item.flags.iter().copied() {
            if let Some(long) = flag.strip_prefix("--") {
                built = if long_set { built.alias(long) } else { built.long(long) };
                long_set = true;
            } else if let Some(short) = flag.strip_prefix('-').and_then(|rest| rest.chars().next()) {
                built = if short_set {
                    built.short_alias(short)
                } else {
                    built.short(short)
                };
                short_set = true;
            }
        }
        built = match item.options.action {
            Some("store_true") => built.action(ArgAction::SetTrue),
            Some("store_false") => built.action(ArgAction::SetFalse),
            Some("count") => built.action(ArgAction::Count),
            Some("append") => built.action(ArgAction::Append).num_args(1),
            _ => match item.options.nargs {
                Some("+") => built.action(ArgAction::Set).num_args(1..),
                Some("*") => built.action(ArgAction::Set).num_args(0..),
                Some("?") => built.action(ArgAction::Set).num_args(0..=1),
                _ => built.action(ArgAction::Set).num_args(1),
            },
        };
        if item.takes_value() {
            if let Some(metavar) = item.options.metavar {
                built = built.value_name(metavar);
            } else {
                built = built.value_name(leak(item.dest().to_uppercase()));
            }
        }
        if item.options.required {
            built = built.required(true);
        }
        if global {
            built = built.global(true);
        }
    }
    if item.takes_value() {
        if let Some(choices) = &item.options.choices {
            built = built.value_parser(PossibleValuesParser::new(choices.clone()));
        } else {
            built = match value_kind(item) {
                "int" => built
                    .value_parser(clap::value_parser!(i64))
                    .allow_negative_numbers(true),
                "float" => built
                    .value_parser(clap::value_parser!(f64))
                    .allow_negative_numbers(true),
                _ => built,
            };
        }
    }
    built
}

fn children<'a>(all: &'a [Command], path: &[&'static str]) -> Vec<&'a Command> {
    all.iter()
        .filter(|command| command.path.len() == path.len() + 1 && command.path[..path.len()] == *path)
        .collect()
}

fn find_in<'a>(all: &'a [Command], path: &[&str]) -> Option<&'a Command> {
    all.iter().find(|command| command.path.as_slice() == path)
}

fn build_command(all: &[Command], command: &Command, lang: &str, translator: &Translator) -> clap::Command {
    let summary = command.summary(lang);
    let name = command.path.last().copied().unwrap_or("bento");
    let mut built = clap::Command::new(name)
        .about(summary)
        .hide(command.hidden)
        .disable_help_subcommand(true);
    let mut own_flags: Vec<&str> = Vec::new();
    for item in &command.args {
        own_flags.extend(item.flags.iter().copied());
        built = built.arg(clap_arg(item, lang, false));
    }
    if let Some(child) = command.default_child {
        let mut child_path = command.path.clone();
        child_path.push(child);
        if let Some(child_command) = find_in(all, &child_path) {
            for item in &child_command.args {
                if !item.positional() && !item.flags.iter().any(|flag| own_flags.contains(flag)) {
                    built = built.arg(clap_arg(item, lang, false));
                }
            }
        }
    }
    let subcommands = children(all, &command.path);
    if !subcommands.is_empty() {
        built = built.subcommand_value_name(leak(translator.t("app.command_metavar")));
        for child in subcommands {
            built = built.subcommand(build_command(all, child, lang, translator));
        }
    }
    built
}

pub fn build_parser(lang: &str) -> clap::Command {
    build_parser_for(all_commands(), lang)
}

pub fn build_parser_for(all: &[Command], lang: &str) -> clap::Command {
    let translator = Translator::new(lang);
    let mut root = clap::Command::new("bento")
        .about(leak(translator.t("app.description")))
        .after_help(leak(translator.t("app.epilog")))
        .version(cli_version())
        .disable_help_subcommand(true)
        .subcommand_value_name(leak(translator.t("app.command_metavar")));
    for item in global_args() {
        root = root.arg(clap_arg(&item, lang, true));
    }
    for command in children(all, &[]) {
        root = root.subcommand(build_command(all, command, lang, &translator));
    }
    root
}

// Namespace -------------------------------------------------------------------------------------

fn extract_single(matches: &ArgMatches, id: &str, kind: &str) -> Option<Value> {
    match kind {
        "int" => matches.try_get_one::<i64>(id).ok().flatten().map(|v| json!(v)),
        "float" => matches.try_get_one::<f64>(id).ok().flatten().map(|v| json!(v)),
        _ => matches.try_get_one::<String>(id).ok().flatten().map(|v| json!(v)),
    }
}

fn extract_many(matches: &ArgMatches, id: &str, kind: &str) -> Option<Value> {
    match kind {
        "int" => matches
            .try_get_many::<i64>(id)
            .ok()
            .flatten()
            .map(|values| json!(values.copied().collect::<Vec<_>>())),
        "float" => matches
            .try_get_many::<f64>(id)
            .ok()
            .flatten()
            .map(|values| json!(values.copied().collect::<Vec<_>>())),
        _ => matches
            .try_get_many::<String>(id)
            .ok()
            .flatten()
            .map(|values| json!(values.cloned().collect::<Vec<_>>())),
    }
}

/// The value of one catalog argument in `matches` (argparse semantics for absent values and defaults).
pub fn arg_value(matches: &ArgMatches, item: &Arg) -> Value {
    let dest = item.dest();
    let kind = value_kind(item);
    let present = matches.try_contains_id(&dest).unwrap_or(false)
        && matches
            .value_source(&dest)
            .is_some_and(|source| source != clap::parser::ValueSource::DefaultValue);
    match item.options.action {
        Some("store_true") => {
            return Value::Bool(
                matches
                    .try_get_one::<bool>(&dest)
                    .ok()
                    .flatten()
                    .copied()
                    .unwrap_or(false),
            );
        }
        Some("store_false") => {
            return Value::Bool(
                matches
                    .try_get_one::<bool>(&dest)
                    .ok()
                    .flatten()
                    .copied()
                    .unwrap_or(true),
            );
        }
        Some("count") => {
            let count = matches.try_get_one::<u8>(&dest).ok().flatten().copied().unwrap_or(0);
            return if count == 0 {
                item.options.default.clone().unwrap_or(Value::Null)
            } else {
                json!(count)
            };
        }
        _ => {}
    }
    if present {
        let parsed = if is_multi(item) || matches!(item.options.nargs, Some("+" | "*")) {
            extract_many(matches, &dest, kind)
        } else {
            extract_single(matches, &dest, kind)
        };
        if let Some(value) = parsed {
            return value;
        }
        // `--flag` with nargs="?" and no value: argparse stores `const` (None).
        return Value::Null;
    }
    if let Some(default) = &item.options.default {
        return default.clone();
    }
    if item.positional() && item.options.nargs == Some("*") {
        return json!([]);
    }
    Value::Null
}

/// The command path selected in `matches` and the leaf matches.
pub fn selected_path(matches: &ArgMatches) -> (Vec<String>, &ArgMatches) {
    let mut path = Vec::new();
    let mut current = matches;
    while let Some((name, sub)) = current.subcommand() {
        path.push(name.to_string());
        current = sub;
    }
    (path, current)
}

/// The argparse-like namespace for a parsed command line.
pub fn namespace(all: &[Command], path: &[String], leaf: &ArgMatches) -> Map<String, Value> {
    let mut args = Map::new();
    for item in global_args() {
        args.insert(item.dest(), arg_value(leaf, &item));
    }
    let refs: Vec<&str> = path.iter().map(String::as_str).collect();
    if let Some(command) = find_in(all, &refs) {
        for item in &command.args {
            args.insert(item.dest(), arg_value(leaf, item));
        }
        if let Some(child) = command.default_child {
            let mut child_path = refs.clone();
            child_path.push(child);
            if let Some(child_command) = find_in(all, &child_path) {
                for item in &child_command.args {
                    if !args.contains_key(&item.dest()) {
                        let value = if item.positional() {
                            item.options
                                .default
                                .clone()
                                .unwrap_or(if item.options.nargs == Some("*") {
                                    json!([])
                                } else {
                                    Value::Null
                                })
                        } else {
                            arg_value(leaf, item)
                        };
                        args.insert(item.dest(), value);
                    }
                }
            }
        }
    }
    args
}

/// The handler path to run: the command itself, its `default_child`, or None (group without subcommand).
pub fn handler_path(all: &[Command], path: &[String]) -> Option<Vec<String>> {
    let refs: Vec<&str> = path.iter().map(String::as_str).collect();
    let command = find_in(all, &refs)?;
    if command.runnable {
        return Some(path.to_vec());
    }
    let child = command.default_child?;
    let mut child_path = path.to_vec();
    child_path.push(child.to_string());
    let child_refs: Vec<&str> = child_path.iter().map(String::as_str).collect();
    find_in(all, &child_refs).filter(|c| c.runnable).map(|_| child_path)
}

// Pre-scan --------------------------------------------------------------------------------------

pub fn prescan(argv: &[String], flag: &str) -> Option<String> {
    let prefix = format!("{flag}=");
    for (index, value) in argv.iter().enumerate() {
        if value == flag && index + 1 < argv.len() {
            return Some(argv[index + 1].clone());
        }
        if let Some(rest) = value.strip_prefix(&prefix) {
            return Some(rest.to_string());
        }
    }
    None
}

pub fn config_file(argv: &[String], environ: &HashMap<String, String>) -> Option<PathBuf> {
    let name = prescan(argv, "--profile")
        .or_else(|| {
            environ
                .get("BENTO_PROFILE")
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        })
        .unwrap_or_else(|| "default".into());
    if !is_valid_profile_name(&name) {
        return None;
    }
    Some(cli_home(environ).join("profiles").join(name).join("config.json"))
}

pub fn json_requested(argv: &[String], environ: &HashMap<String, String>) -> bool {
    argv.iter().any(|arg| arg == "--json")
        || matches!(
            environ.get("BENTO_JSON").map(|v| v.trim().to_lowercase()).as_deref(),
            Some("1" | "true" | "yes")
        )
}

/// The deepest known command named by the leading words of `argv` (for usage lines in errors).
fn deepest_known(all: &[Command], argv: &[String]) -> Vec<&'static str> {
    let mut path: Vec<&'static str> = Vec::new();
    for word in argv.iter().filter(|word| !word.starts_with('-')) {
        let depth = path.len();
        let found = all
            .iter()
            .find(|c| c.path.len() == depth + 1 && c.path[..depth] == path[..] && c.path[depth] == word.as_str());
        if let Some(found) = found {
            path.push(found.path[depth]);
        }
    }
    path
}

fn subcommand_mut<'a>(root: &'a mut clap::Command, path: &[&str]) -> &'a mut clap::Command {
    match path.split_first() {
        Some((first, rest)) if root.find_subcommand(first).is_some() => match root.find_subcommand_mut(first) {
            Some(next) => subcommand_mut(next, rest),
            None => unreachable!("subcommand checked above"),
        },
        _ => root,
    }
}

fn usage_error(root: &mut clap::Command, all: &[Command], argv: &[String], error: &clap::Error) -> CliError {
    let rendered = error.render().to_string();
    let first = rendered.lines().next().unwrap_or("").trim();
    let message = first.strip_prefix("error: ").unwrap_or(first).to_string();
    let path = deepest_known(all, argv);
    let usage = subcommand_mut(root, &path).render_usage().to_string();
    let mut details = Map::new();
    details.insert("usage".into(), Value::String(usage.trim().to_string()));
    CliError::new("usage_error", &message, details, Some(EXIT_USAGE))
}

// Run -------------------------------------------------------------------------------------------

pub async fn run(argv: Vec<String>, options: RunOptions) -> i32 {
    let environ = options.environ.unwrap_or_else(|| std::env::vars().collect());
    let lang = detect_lang(
        prescan(&argv, "--lang").as_deref(),
        &environ,
        config_file(&argv, &environ).as_deref(),
    );
    let translator = Translator::new(lang);
    let quiet = argv.iter().any(|arg| arg == "-q" || arg == "--quiet");
    let streams = options.streams.unwrap_or_else(Streams::process);
    let mut out = Output::with_streams(json_requested(&argv, &environ), quiet, translator, streams);
    let all = all_commands();
    let mut root = build_parser_for(all, lang);
    if argv.is_empty() {
        let help = root.render_help().to_string();
        out.write_stdout(&format!("{help}\n"));
        return 0;
    }
    let mut full = vec!["bento".to_string()];
    full.extend(argv.iter().cloned());
    let matches = match root.clone().try_get_matches_from(full) {
        Ok(matches) => matches,
        Err(error) => match error.kind() {
            ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
                out.write_stdout(&error.render().to_string());
                return 0;
            }
            _ => {
                let cli_error = usage_error(&mut root, all, &argv, &error);
                out.error(&cli_error);
                return cli_error.exit_code;
            }
        },
    };
    let (path, leaf) = selected_path(&matches);
    let args = namespace(all, &path, leaf);
    out.json_mode = args.get("json").and_then(Value::as_bool).unwrap_or(false) || out.json_mode;
    out.quiet = args.get("quiet").and_then(Value::as_bool).unwrap_or(false);

    let Some(handler) = handler_path(all, &path) else {
        if !out.json_mode {
            let refs: Vec<&str> = path.iter().map(String::as_str).collect();
            let help = subcommand_mut(&mut root, &refs).render_help().to_string();
            out.write_stderr(&format!("{help}\n"));
        }
        let mut details = Map::new();
        details.insert("command".into(), Value::String(path.join(" ")));
        let error = CliError::new(
            "usage_error",
            &translator.t("app.subcommand_required"),
            details,
            Some(EXIT_USAGE),
        );
        out.error(&error);
        return error.exit_code;
    };
    let (profile, profile_explicit) = match resolve_profile(&args, &environ) {
        Ok(found) => found,
        Err(error) => {
            out.error(&error);
            return error.exit_code;
        }
    };
    let mut ctx = Context::with_profile(
        args,
        out,
        environ,
        profile,
        profile_explicit,
        options.start_daemon,
        options.check,
    );
    let handler_refs: Vec<&str> = handler.iter().map(String::as_str).collect();
    // `daemon run` and `serve webdav` handle SIGINT themselves (orderly stop); everything else is interrupted by
    // Ctrl-C.
    let owns_signals = handler_refs == ["daemon", "run"] || handler_refs == ["serve", "webdav"];
    let result = if owns_signals {
        Some(crate::commands::dispatch(&handler_refs, &mut ctx).await)
    } else {
        tokio::select! {
            result = crate::commands::dispatch(&handler_refs, &mut ctx) => Some(result),
            _ = tokio::signal::ctrl_c() => None,
        }
    };
    let code = match result {
        Some(Ok(code)) => code,
        Some(Err(error)) => {
            ctx.out.error(&error);
            error.exit_code
        }
        None => {
            let error = CliError::new(
                "interrupted",
                &translator.t("app.interrupted"),
                Map::new(),
                Some(EXIT_INTERRUPTED),
            );
            ctx.out.error(&error);
            EXIT_INTERRUPTED
        }
    };
    let broken_pipe = ctx.out.broken_pipe;
    ctx.close();
    if broken_pipe { 0 } else { code }
}

/// In-memory entry point for command tests (A25/A26 flow tests).
#[cfg(test)]
pub mod testing {
    use std::collections::HashMap;

    use serde_json::Value;

    use super::{RunOptions, run};
    use crate::output::Streams;

    #[derive(Debug, Clone)]
    pub struct CliResult {
        pub code: i32,
        pub stdout: String,
        pub stderr: String,
    }

    impl CliResult {
        /// The single JSON document on stdout.
        pub fn json(&self) -> Value {
            serde_json::from_str(self.stdout.trim()).unwrap_or(Value::Null)
        }

        /// `["error"]` of the last JSON line on stderr.
        pub fn error(&self) -> Value {
            self.stderr
                .lines()
                .rev()
                .find_map(|line| serde_json::from_str::<Value>(line).ok())
                .and_then(|document| document.get("error").cloned())
                .unwrap_or(Value::Null)
        }
    }

    pub async fn invoke(args: &[&str], environ: HashMap<String, String>, stdin: &str) -> CliResult {
        let (streams, stdout, stderr) = Streams::captured(stdin);
        let argv: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let code = run(
            argv,
            RunOptions {
                streams: Some(streams),
                environ: Some(environ),
                ..RunOptions::default()
            },
        )
        .await;
        CliResult {
            code,
            stdout: stdout.contents(),
            stderr: stderr.contents(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{ArgOptions, arg};

    fn sample() -> Vec<Command> {
        vec![
            Command {
                path: vec!["devices"],
                summary_en: "Devices",
                summary_es: "Dispositivos",
                default_child: Some("ls"),
                ..Command::default()
            },
            Command {
                path: vec!["devices", "ls"],
                summary_en: "List",
                summary_es: "Lista",
                runnable: true,
                args: vec![arg(
                    &["--all"],
                    "a",
                    "a",
                    ArgOptions {
                        action: Some("store_true"),
                        ..ArgOptions::default()
                    },
                )],
                ..Command::default()
            },
            Command {
                path: vec!["upload"],
                summary_en: "Upload",
                summary_es: "Subir",
                runnable: true,
                args: vec![
                    arg(
                        &["local"],
                        "l",
                        "l",
                        ArgOptions {
                            nargs: Some("+"),
                            metavar: Some("LOCAL"),
                            ..ArgOptions::default()
                        },
                    ),
                    arg(
                        &["--to"],
                        "t",
                        "t",
                        ArgOptions {
                            metavar: Some("PATH"),
                            ..ArgOptions::default()
                        },
                    ),
                    arg(
                        &["--jobs"],
                        "j",
                        "j",
                        ArgOptions {
                            type_: Some("int"),
                            default: Some(json!(2)),
                            ..ArgOptions::default()
                        },
                    ),
                    arg(
                        &["--exclude"],
                        "e",
                        "e",
                        ArgOptions {
                            action: Some("append"),
                            ..ArgOptions::default()
                        },
                    ),
                    arg(
                        &["--from"],
                        "f",
                        "f",
                        ArgOptions {
                            dest: Some("date_from"),
                            ..ArgOptions::default()
                        },
                    ),
                ],
                ..Command::default()
            },
            Command {
                path: vec!["vault"],
                summary_en: "Vault",
                summary_es: "Bóveda",
                ..Command::default()
            },
            Command {
                path: vec!["vault", "status"],
                summary_en: "S",
                summary_es: "S",
                runnable: true,
                ..Command::default()
            },
        ]
    }

    fn parse(all: &[Command], args: &[&str]) -> Result<(Vec<String>, Map<String, Value>), clap::Error> {
        let mut full = vec!["bento"];
        full.extend(args);
        let matches = build_parser_for(all, "en").try_get_matches_from(full)?;
        let (path, leaf) = selected_path(&matches);
        let ns = namespace(all, &path, leaf);
        Ok((path, ns))
    }

    #[test]
    fn global_flags_work_before_and_after_the_command() {
        let all = sample();
        for args in [
            vec!["--json", "--profile", "work", "vault", "status"],
            vec!["vault", "status", "--json", "--profile", "work"],
        ] {
            let (path, ns) = parse(&all, &args).unwrap();
            assert_eq!(path, vec!["vault", "status"]);
            assert_eq!(ns["json"], true);
            assert_eq!(ns["profile"], "work");
            assert_eq!(ns["yes"], false);
            assert_eq!(ns["timeout"], Value::Null);
        }
    }

    #[test]
    fn subcommand_specific_values() {
        let all = sample();
        let (path, ns) = parse(
            &all,
            &[
                "upload",
                "a",
                "b",
                "--to",
                "/X",
                "--jobs",
                "4",
                "--exclude",
                "*.tmp",
                "--exclude",
                "sub",
                "--from",
                "2024",
            ],
        )
        .unwrap();
        assert_eq!(path, vec!["upload"]);
        assert_eq!(ns["local"], json!(["a", "b"]));
        assert_eq!(ns["to"], "/X");
        assert_eq!(ns["jobs"], 4);
        assert_eq!(ns["exclude"], json!(["*.tmp", "sub"]));
        assert_eq!(ns["date_from"], "2024");
        let (_, defaults) = parse(&all, &["upload", "a"]).unwrap();
        assert_eq!(defaults["jobs"], 2);
        assert_eq!(defaults["exclude"], Value::Null);
        assert!(parse(&all, &["upload"]).is_err());
        assert!(parse(&all, &["upload", "a", "--jobs", "x"]).is_err());
        assert!(parse(&all, &["--target", "nope", "vault", "status"]).is_err());
    }

    #[test]
    fn default_child_runs_for_the_group() {
        let all = sample();
        let (path, ns) = parse(&all, &["devices", "--all"]).unwrap();
        assert_eq!(path, vec!["devices"]);
        assert_eq!(ns["all"], true);
        assert_eq!(
            handler_path(&all, &path),
            Some(vec!["devices".to_string(), "ls".to_string()])
        );
        let (vault, _) = parse(&all, &["vault"]).unwrap();
        assert_eq!(handler_path(&all, &vault), None);
    }

    #[test]
    fn prescan_and_json_detection() {
        let argv: Vec<String> = ["--lang=en", "--profile", "work"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(prescan(&argv, "--lang").as_deref(), Some("en"));
        assert_eq!(prescan(&argv, "--profile").as_deref(), Some("work"));
        let mut env = HashMap::new();
        assert!(!json_requested(&argv, &env));
        env.insert("BENTO_JSON".to_string(), "Yes".to_string());
        assert!(json_requested(&argv, &env));
        let bad: Vec<String> = vec!["--profile".into(), "../x".into()];
        assert!(config_file(&bad, &HashMap::new()).is_none());
    }

    #[test]
    fn version_is_the_repository_version() {
        assert_eq!(cli_version(), include_str!("../../../../../VERSION").trim());
        assert_eq!(
            cli_version(),
            bento_infrastructure::settings::Settings::default().app_version
        );
        let error = build_parser_for(&sample(), "en")
            .try_get_matches_from(["bento", "--version"])
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::DisplayVersion);
        assert!(error.render().to_string().contains(cli_version()));
    }
}

//! CLI parsing against the real command catalog (the parser tests in `app.rs`
//! use a synthetic catalog). The packaged guide is tested in `commands/agent.rs`;
//! sidecar delegation is not tested here: `main.rs` calls the launcher directly
//! (`desktop/launcher.rs` tests its surface).

use std::collections::{BTreeSet, HashMap};

use serde_json::{Map, Value, json};

use crate::app::testing::{CliResult, invoke};
use crate::app::{build_parser, handler_path, namespace, selected_path};
use crate::catalog::{all_commands, catalog_document};
use crate::completion::{SHELLS, completion_script};

/// Minimal valid argv for every runnable command (positionals and required flags).
const SAMPLES: &[(&str, &[&str])] = &[
    ("setup", &["setup"]),
    ("status", &["status"]),
    ("login", &["login", "--phone", "+573001112233", "--code", "12345"]),
    ("logout", &["logout", "--yes"]),
    ("whoami", &["whoami"]),
    ("vault", &["vault"]),
    ("vault status", &["vault", "status"]),
    ("vault create", &["vault", "create"]),
    ("vault unlock", &["vault", "unlock", "--recovery-code", "AAAA-BBBB"]),
    ("vault recovery rotate", &["vault", "recovery", "rotate", "--yes"]),
    ("vault recovery verify", &["vault", "recovery", "verify", "AAAA-BBBB"]),
    ("vault recovery confirm", &["vault", "recovery", "confirm", "AAAA-BBBB"]),
    ("key", &["key"]),
    ("key status", &["key", "status"]),
    ("key protect", &["key", "protect"]),
    ("key unprotect", &["key", "unprotect"]),
    ("pair", &["pair", "--wait"]),
    ("pair status", &["pair", "status", "pair_1"]),
    ("pair approve", &["pair", "approve", "pair_1"]),
    ("pair reject", &["pair", "reject", "pair_1"]),
    ("pair cancel", &["pair", "cancel", "pair_1"]),
    ("pair confirm", &["pair", "confirm", "pair_1"]),
    ("pair request", &["pair", "request", "--no-wait"]),
    ("pair requests", &["pair", "requests"]),
    ("pair show-code", &["pair", "show-code", "--no-wait"]),
    ("pair add", &["pair", "add", "K7Q2-MXR9-T4WA", "--approve"]),
    ("pair review", &["pair", "review", "req_1"]),
    ("pair accept", &["pair", "accept", "req_1", "--number", "47"]),
    ("pair deny", &["pair", "deny", "req_1"]),
    ("join", &["join", "K7Q2-MXR9-T4WA"]),
    ("devices", &["devices", "--include-removed"]),
    ("devices ls", &["devices", "ls"]),
    ("devices rename", &["devices", "rename", "dev_1", "Portátil"]),
    (
        "devices remove",
        &["devices", "remove", "dev_1", "--exclude", "dev_2", "dev_3", "--yes"],
    ),
    ("devices ack", &["devices", "ack", "dev_1"]),
    ("ls", &["ls", "/Fotos", "-l", "--all"]),
    ("tree", &["tree", "/", "--depth", "2", "--no-files"]),
    ("stat", &["stat", "/a", "id:asset_1"]),
    ("mkdir", &["mkdir", "-p", "/a/b"]),
    ("mv", &["mv", "/a", "/b", "/c"]),
    ("rename", &["rename", "/a", "b"]),
    ("rm", &["rm", "-r", "/a"]),
    ("open", &["open", "/a.pdf"]),
    (
        "upload",
        &[
            "upload",
            "a",
            "b",
            "--to",
            "/X",
            "--exclude",
            "*.tmp",
            "--include",
            "*.jpg",
            "--jobs",
            "3",
            "--dry-run",
        ],
    ),
    ("download", &["download", "/a", "--to", ".", "-r", "--overwrite"]),
    ("cat", &["cat", "/a.txt"]),
    (
        "serve webdav",
        &["serve", "webdav", "--port", "0", "--bind", "0.0.0.0", "--allow-remote"],
    ),
    (
        "find",
        &[
            "find",
            "luz",
            "--in",
            "/Documentos",
            "--type",
            "document",
            "--from",
            "2024-01-01",
            "--to",
            "2024-12-31",
        ],
    ),
    ("photos", &["photos"]),
    ("photos timeline", &["photos", "timeline", "--limit", "10"]),
    ("albums", &["albums"]),
    ("albums ls", &["albums", "ls"]),
    ("albums create", &["albums", "create", "Viaje"]),
    ("albums show", &["albums", "show", "Viaje"]),
    ("albums add", &["albums", "add", "Viaje", "/a.jpg"]),
    ("albums remove", &["albums", "remove", "id:album_1", "/a.jpg"]),
    ("favorite", &["favorite", "/a.jpg", "--off"]),
    ("trash", &["trash", "--all"]),
    ("trash ls", &["trash", "ls"]),
    ("trash restore", &["trash", "restore", "id:asset_1"]),
    ("trash purge", &["trash", "purge", "id:asset_1", "--yes"]),
    ("trash empty", &["trash", "empty", "--yes"]),
    ("telemetry", &["telemetry"]),
    ("telemetry status", &["telemetry", "status"]),
    ("telemetry on", &["telemetry", "on"]),
    ("telemetry off", &["telemetry", "off"]),
    ("telemetry reset", &["telemetry", "reset"]),
    ("telemetry delete", &["telemetry", "delete"]),
    ("backup", &["backup"]),
    ("backup ls", &["backup", "ls"]),
    ("backup add", &["backup", "add", ".", "--label", "Docs"]),
    ("backup remove", &["backup", "remove", "src_1"]),
    ("backup enable", &["backup", "enable", "src_1"]),
    ("backup disable", &["backup", "disable", "src_1"]),
    ("backup scan", &["backup", "scan", "src_1"]),
    ("backup suggestions", &["backup", "suggestions"]),
    (
        "backup policy",
        &[
            "backup",
            "policy",
            "--pause",
            "--pause-on-battery",
            "off",
            "--bandwidth-kbps",
            "500",
        ],
    ),
    ("spaces", &["spaces"]),
    ("spaces ls", &["spaces", "ls"]),
    ("spaces create", &["spaces", "create", "Familia", "--color", "green"]),
    ("spaces show", &["spaces", "show", "Familia"]),
    ("spaces rename", &["spaces", "rename", "Familia", "Casa"]),
    ("spaces members", &["spaces", "members", "Familia", "--former"]),
    ("spaces remove", &["spaces", "remove", "Familia", "@carlos", "--yes"]),
    (
        "spaces verify",
        &["spaces", "verify", "Familia", "7", "--emojis", "🐙 🌵"],
    ),
    ("spaces invite", &["spaces", "invite", "Familia"]),
    ("spaces invites", &["spaces", "invites", "Familia", "--finished"]),
    ("spaces approve", &["spaces", "approve", "Familia", "inv_1", "7"]),
    ("spaces reject", &["spaces", "reject", "Familia", "inv_1", "7"]),
    ("spaces revoke", &["spaces", "revoke", "Familia", "inv_1"]),
    (
        "spaces join",
        &["spaces", "join", "https://bento.example/invite#v=1&d=x", "--wait"],
    ),
    ("spaces joins", &["spaces", "joins"]),
    ("spaces cancel-join", &["spaces", "cancel-join", "join_1"]),
    (
        "spaces leave",
        &["spaces", "leave", "Familia", "--discard-pending", "--yes"],
    ),
    (
        "spaces delete",
        &["spaces", "delete", "Familia", "--confirm", "Familia"],
    ),
    ("spaces dismiss", &["spaces", "dismiss", "Familia"]),
    ("spaces repair", &["spaces", "repair", "Familia"]),
    (
        "spaces transfer",
        &["spaces", "transfer", "--to", "Familia", "--move", "/a.jpg", "/Viaje"],
    ),
    ("spaces transfers", &["spaces", "transfers"]),
    ("spaces transfers ls", &["spaces", "transfers", "ls"]),
    ("spaces transfers show", &["spaces", "transfers", "show", "xfer_1"]),
    ("spaces transfers undo", &["spaces", "transfers", "undo", "xfer_1"]),
    ("spaces transfers cancel", &["spaces", "transfers", "cancel", "xfer_1"]),
    ("sync", &["sync"]),
    ("sync status", &["sync", "status"]),
    ("sync now", &["sync", "now"]),
    ("activity", &["activity", "--watch"]),
    ("jobs", &["jobs", "--state", "failed"]),
    ("jobs ls", &["jobs", "ls"]),
    ("jobs retry", &["jobs", "retry", "job_1"]),
    ("reindex", &["reindex"]),
    // Newer commands.
    ("index repair", &["index", "repair", "--all"]),
    ("index cancel", &["index", "cancel"]),
    ("telegram chats", &["telegram", "chats", "--query", "Ana"]),
    (
        "share",
        &["share", "/a.jpg", "--chat", "42", "--caption", "hola", "--yes"],
    ),
    ("import", &["import", "--chat", "42", "--message-ids", "1", "2"]),
    ("import list", &["import", "list", "--chat", "42", "--kind", "photo"]),
    (
        "import takeout",
        &[
            "import",
            "takeout",
            "/a/takeout-001.zip",
            "/a/takeout-002.zip",
            "--preview",
        ],
    ),
    ("import takeout", &["import", "takeout", "--status"]),
    ("import takeout", &["import", "takeout", "--status", "tki_1"]),
    ("import takeout", &["import", "takeout", "--pause", "tki_1"]),
    ("import takeout", &["import", "takeout", "--resume", "tki_1"]),
    ("import takeout", &["import", "takeout", "--retry-failed", "tki_1"]),
    ("import takeout", &["import", "takeout", "--cancel", "tki_1"]),
    ("settings", &["settings"]),
    ("settings ls", &["settings", "ls"]),
    ("settings get", &["settings", "get", "ocr_provider"]),
    ("settings set", &["settings", "set", "ocr_provider=disabled"]),
    ("settings schema", &["settings", "schema"]),
    ("addons", &["addons"]),
    ("addons list", &["addons", "list"]),
    ("addons install", &["addons", "install", "ocr", "--no-wait"]),
    ("addons remove", &["addons", "remove", "llama-server", "--yes"]),
    ("doctor", &["doctor"]),
    ("version", &["version"]),
    ("upgrade", &["upgrade", "0.4.6", "--check"]),
    ("daemon", &["daemon"]),
    ("daemon status", &["daemon", "status"]),
    ("daemon start", &["daemon", "start"]),
    ("daemon stop", &["daemon", "stop"]),
    ("daemon restart", &["daemon", "restart"]),
    ("daemon run", &["daemon", "run"]),
    ("daemon logs", &["daemon", "logs", "-f", "-n", "10", "--name", "api"]),
    ("daemon install-service", &["daemon", "install-service"]),
    ("daemon uninstall-service", &["daemon", "uninstall-service"]),
    ("completion", &["completion", "bash"]),
    ("config lang", &["config", "lang", "en"]),
    ("commands", &["commands"]),
    ("guide", &["guide"]),
    (
        "api",
        &["api", "GET", "/drive/items", "--query", "limit=1", "--data", "{}"],
    ),
];

fn parse(lang: &str, args: &[&str]) -> Result<(Vec<String>, Map<String, Value>), clap::Error> {
    let mut full = vec!["bento"];
    full.extend(args);
    let matches = build_parser(lang).try_get_matches_from(full)?;
    let (path, leaf) = selected_path(&matches);
    let ns = namespace(all_commands(), &path, leaf);
    Ok((path, ns))
}

/// The CLI in memory with an isolated home and an API nobody listens on (these commands never reach it).
async fn offline_cli(args: &[&str], extra: &[(&str, &str)]) -> (CliResult, tempfile::TempDir) {
    let home = tempfile::tempdir().unwrap();
    let mut environ: HashMap<String, String> = [
        (
            "BENTO_HOME",
            home.path().join("cli-home").to_string_lossy().into_owned(),
        ),
        (
            "BENTO_DESKTOP_USER_DATA",
            home.path().join("no-desktop").to_string_lossy().into_owned(),
        ),
        ("BENTO_LANG", "en".to_string()),
        ("PATH", "/usr/bin:/bin".to_string()),
        ("BENTO_API_URL", "http://127.0.0.1:9".to_string()),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_string(), value))
    .collect();
    for (key, value) in extra {
        environ.insert(key.to_string(), value.to_string());
    }
    (invoke(args, environ, "").await, home)
}

#[test]
fn every_runnable_command_has_a_parsing_sample() {
    let runnable: BTreeSet<String> = all_commands()
        .iter()
        .filter(|command| !command.hidden && (command.runnable || command.default_child.is_some()))
        .map(|command| command.name())
        .collect();
    let samples: BTreeSet<String> = SAMPLES.iter().map(|(name, _)| name.to_string()).collect();
    assert_eq!(runnable, samples);
}

#[test]
fn every_command_parses_and_dispatches() {
    for (name, argv) in SAMPLES {
        let (path, _) = parse("en", argv).unwrap_or_else(|error| panic!("{name}: {error}"));
        let command = all_commands().iter().find(|command| command.name() == *name).unwrap();
        let mut expected: Vec<String> = command.path.iter().map(|part| part.to_string()).collect();
        if !command.runnable {
            expected.push(command.default_child.unwrap().to_string());
        }
        let handler = handler_path(all_commands(), &path).unwrap_or_else(|| panic!("{name}: no handler"));
        assert_eq!(handler, expected, "{name}");
        let refs: Vec<&str> = handler.iter().map(String::as_str).collect();
        assert!(crate::commands::has_handler(&refs), "{name}");
    }
}

#[test]
fn global_flags_work_before_and_after_the_command() {
    let (_, before) = parse("es", &["--json", "--profile", "work", "ls", "/A"]).unwrap();
    let (_, after) = parse(
        "es",
        &["ls", "/A", "--json", "--profile", "work", "-y", "--timeout", "5"],
    )
    .unwrap();
    for ns in [&before, &after] {
        assert_eq!(ns["json"], true);
        assert_eq!(ns["profile"], "work");
        assert_eq!(ns["path"], "/A");
    }
    assert_eq!(after["yes"], true);
    assert_eq!(after["timeout"].as_f64(), Some(5.0));
}

#[test]
fn subcommand_specific_values() {
    let sample = |name: &str| SAMPLES.iter().find(|(key, _)| *key == name).unwrap().1;
    let (_, ns) = parse("en", sample("import list")).unwrap();
    assert_eq!(ns["list_chat"], 42);
    assert_eq!(ns["kind"], "photo");
    let (_, ns) = parse("en", sample("devices remove")).unwrap();
    assert_eq!(ns["exclude"], json!(["dev_2", "dev_3"]));
}

/// The `tree` half of the subcommand-specific values test (and its parsing sample).
#[test]
fn tree_files_flags_parse() {
    let (_, ns) = parse("en", &["tree"]).unwrap();
    assert_eq!(ns["files"], true);
    assert_eq!(ns["depth"], 3);
    let (path, ns) = parse("en", &["tree", "/", "--depth", "2", "--no-files"]).unwrap();
    assert_eq!(path, ["tree"]);
    assert_eq!(ns["files"], false);
}

#[tokio::test]
async fn usage_errors_are_json_with_exit_2() {
    let (result, _home) = offline_cli(&["ls", "--json", "--bogus"], &[]).await;
    assert_eq!(result.code, 2, "{}", result.stderr);
    assert_eq!(result.stdout, "");
    assert_eq!(result.error()["code"], "usage_error");
    assert_eq!(result.error()["exit_code"], 2);
    let (missing, _home) = offline_cli(&["mv", "/only-one", "--json"], &[]).await;
    assert_eq!(missing.code, 2, "{}", missing.stderr);
}

#[tokio::test]
async fn group_without_subcommand_is_a_usage_error() {
    let (result, _home) = offline_cli(&["vault", "recovery", "--json"], &[]).await;
    assert_eq!(result.code, 2, "{}", result.stderr);
    assert_eq!(result.error()["details"]["command"], "vault recovery");
}

#[tokio::test]
async fn no_arguments_prints_help() {
    let (result, _home) = offline_cli(&[], &[]).await;
    assert_eq!(result.code, 0, "{}", result.stderr);
    assert!(result.stdout.contains("bento setup"), "{}", result.stdout);
}

#[tokio::test]
async fn bento_json_env_enables_json() {
    let (result, _home) = offline_cli(&["commands"], &[("BENTO_JSON", "1")]).await;
    assert_eq!(result.json()["name"], "bento", "{}", result.stdout);
}

#[tokio::test]
async fn commands_catalog_shape() {
    let (result, _home) = offline_cli(&["commands", "--json"], &[]).await;
    let document = result.json();
    assert_eq!(document, catalog_document(document["version"].as_str().unwrap()));
    let commands = document["commands"].as_array().unwrap();
    let names: BTreeSet<&str> = commands
        .iter()
        .map(|command| command["name"].as_str().unwrap())
        .collect();
    for name in [
        "setup",
        "join",
        "pair",
        "upload",
        "mkdir",
        "vault recovery rotate",
        "daemon install-service",
        "guide",
        "api",
    ] {
        assert!(names.contains(name), "{name}");
    }
    let upload = commands.iter().find(|command| command["name"] == "upload").unwrap();
    assert_eq!(upload["output"], "UploadSummary");
    let flag = |name: &str| {
        upload["args"]
            .as_array()
            .unwrap()
            .iter()
            .find(|arg| arg["name"] == name)
            .cloned()
            .unwrap()
    };
    assert_eq!(flag("local")["kind"], "positional");
    assert_eq!(flag("local")["repeatable"], true);
    assert_eq!(flag("--exclude")["repeatable"], true);
    assert!(
        document["exit_codes"]["6"]
            .as_str()
            .unwrap()
            .starts_with("setup required")
    );
    assert!(!names.contains("_sidecar"));
}

#[test]
fn completion_scripts_cover_the_catalog() {
    for shell in SHELLS {
        let script = completion_script(shell).unwrap();
        let to = if *shell == "fish" { "-l to" } else { "--to" };
        for word in ["upload", "mkdir", "recovery", "install-service", "json", to] {
            assert!(script.contains(word), "{shell}: {word}");
        }
    }
}

#[tokio::test]
async fn version_flag() {
    let (result, _home) = offline_cli(&["--version"], &[]).await;
    assert_eq!(result.code, 0, "{}", result.stderr);
    assert!(result.stdout.starts_with("bento "), "{}", result.stdout);
}

/// Serves `body` as the answer to every HTTP request (the release `VERSION` file).
fn serve_text(body: &'static str) -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut buffer = [0u8; 2048];
            let _ = stream.read(&mut buffer);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });
    url
}

#[test]
fn update_is_an_alias_of_upgrade() {
    let (path, ns) = parse("en", &["update", "0.4.6", "--check"]).unwrap();
    assert_eq!(path, vec!["update"]);
    assert_eq!(ns["release"], "0.4.6");
    assert_eq!(ns["check"], true);
    assert!(crate::commands::has_handler(&["update"]));
}

#[tokio::test]
async fn upgrade_check_compares_with_the_published_version() {
    let newer = serve_text("999.0.0\n");
    let (result, _home) = offline_cli(&["upgrade", "--check", "--json"], &[("BENTO_CLI_BASE_URL", &newer)]).await;
    assert_eq!(result.code, 0, "{}", result.stderr);
    let doc: Value = serde_json::from_str(&result.stdout).unwrap();
    assert_eq!(doc["status"], "available");
    assert_eq!(doc["latest"], "999.0.0");
    assert_eq!(doc["update_available"], true);

    let older = serve_text("v0.0.1");
    let (result, _home) = offline_cli(&["update", "--json"], &[("BENTO_CLI_BASE_URL", &older)]).await;
    assert_eq!(result.code, 0, "{}", result.stderr);
    let doc: Value = serde_json::from_str(&result.stdout).unwrap();
    assert_eq!(doc["status"], "up_to_date");
    assert_eq!(doc["current"], crate::app::cli_version());
}

#[tokio::test]
async fn upgrade_rejects_an_invalid_version_and_reports_unreachable_releases() {
    let (result, _home) = offline_cli(&["upgrade", "latest; rm", "--json"], &[]).await;
    assert_eq!(result.code, 2, "{}", result.stderr);
    let (result, _home) = offline_cli(
        &["upgrade", "--check", "--json"],
        &[("BENTO_CLI_BASE_URL", "http://127.0.0.1:9")],
    )
    .await;
    assert_eq!(result.code, 5, "{}", result.stderr);
    assert_eq!(result.error()["code"], "upgrade_unreachable");
}

#[tokio::test]
async fn takeout_status_and_actions_parse_and_need_one_mode() {
    let (_, absent) = parse("en", &["import", "takeout", "/a.zip"]).unwrap();
    assert_eq!(absent["status"], false);
    let (_, newest) = parse("en", &["import", "takeout", "--status"]).unwrap();
    assert_eq!(newest["status"], Value::Null);
    let (_, one) = parse("en", &["import", "takeout", "--status", "tki_1"]).unwrap();
    assert_eq!(one["status"], "tki_1");
    let (_, retry) = parse("en", &["import", "takeout", "--retry-failed", "tki_1"]).unwrap();
    assert_eq!(retry["retry_failed"], "tki_1");
    for argv in [
        &["import", "takeout", "--json"][..],
        &["import", "takeout", "/a.zip", "--pause", "tki_1", "--json"],
        &["import", "takeout", "--pause", "tki_1", "--cancel", "tki_1", "--json"],
    ] {
        let (result, _home) = offline_cli(argv, &[]).await;
        assert_eq!(result.code, 2, "{argv:?}: {}", result.stderr);
        assert_eq!(result.error()["code"], "usage_error");
    }
}

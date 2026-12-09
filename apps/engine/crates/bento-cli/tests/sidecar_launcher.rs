//! The desktop sidecar launcher as a real process (with the `model-file` probe of the smart
//! search settings).
//! Each test runs the built `bento-sidecar` with a clean environment over its own
//! data directory on local storage; nothing leaves 127.0.0.1.
//!
//! Moving secrets out of the environment mutates the process environment, so it has its own binary
//! (`tests/sidecar_secrets.rs`). The pure helpers (probe lines, readiness line, writable-directory probe, loopback
//! listener) are unit-tested in `src/desktop/launcher.rs`.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};

use bento_cli::desktop::launcher::READY_PREFIX;
use bento_infrastructure::db::migrate::{current_revision, head_revision};

const SIDECAR: &str = env!("CARGO_BIN_EXE_bento-sidecar");

fn environment(root: &Path, extra: &[(&str, &str)]) -> HashMap<String, String> {
    let mut environ: HashMap<String, String> = [
        ("PATH", std::env::var("PATH").unwrap_or_default()),
        ("HOME", root.to_string_lossy().into_owned()),
        ("HOST", "127.0.0.1".to_string()),
        ("DATA_DIR", root.join("data").to_string_lossy().into_owned()),
        ("STORAGE_BACKEND", "local".to_string()),
        ("OCR_PROVIDER", "disabled".to_string()),
        ("EMBEDDINGS_PROVIDER", "disabled".to_string()),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_string(), value))
    .collect();
    // The dynamic loader needs these to find a libheif built outside the system paths (CI, dev prefixes).
    for key in [
        "LD_LIBRARY_PATH",
        "DYLD_LIBRARY_PATH",
        "DYLD_FALLBACK_LIBRARY_PATH",
        "SYSTEMROOT",
    ] {
        if let Ok(value) = std::env::var(key) {
            environ.insert(key.to_string(), value);
        }
    }
    for (key, value) in extra {
        environ.insert(key.to_string(), value.to_string());
    }
    environ
}

fn sidecar(args: &[&str], environ: &HashMap<String, String>, root: &Path) -> Command {
    let mut command = Command::new(SIDECAR);
    command
        .args(args)
        .env_clear()
        .envs(environ)
        .current_dir(root)
        .stdin(Stdio::null());
    command
}

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

fn run(args: &[&str], environ: &HashMap<String, String>, root: &Path) -> Run {
    let output = sidecar(args, environ, root).output().expect("run the sidecar");
    Run {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// A running `api` process, killed when dropped.
struct Api(Child);

impl Drop for Api {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Starts `bento-sidecar <args>` and waits for its `BENTO_API_READY` line; returns the process and the port.
fn start_api(args: &[&str], environ: &HashMap<String, String>, root: &Path) -> (Api, u16) {
    let mut child = sidecar(args, environ, root)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn the API");
    let stdout = child.stdout.take().unwrap();
    let api = Api(child);
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if let Some(rest) = line.strip_prefix(READY_PREFIX) {
                let _ = sender.send(rest.to_string());
                break;
            }
        }
    });
    let ready = receiver
        .recv_timeout(Duration::from_secs(60))
        .expect("the API never announced readiness");
    let port = serde_json::from_str::<Value>(&ready).unwrap()["port"].as_u64().unwrap() as u16;
    (api, port)
}

#[cfg(target_os = "linux")]
fn assert_not_in_cmdline(api: &Api, token: &str) {
    let cmdline = std::fs::read(format!("/proc/{}/cmdline", api.0.id())).unwrap();
    assert!(
        !String::from_utf8_lossy(&cmdline).contains(token),
        "the token reached argv"
    );
}

#[cfg(not(target_os = "linux"))]
fn assert_not_in_cmdline(_api: &Api, _token: &str) {}

#[test]
fn migrate_command_upgrades_the_configured_database() {
    let dir = tempfile::tempdir().unwrap();
    let environ = environment(dir.path(), &[]);
    let migrated = run(&["migrate"], &environ, dir.path());
    assert_eq!(migrated.code, 0, "{}", migrated.stderr);
    let database = dir.path().join("data").join("db").join("bento.sqlite3");
    assert_eq!(current_revision(&database).as_deref(), Some(head_revision()));
}

#[test]
fn api_migrate_flag_notes_the_migrations_on_stderr_only() {
    // `api --migrate` upgrades the database in process before serving, observed from outside: the
    // migration note goes to stderr and stdout carries only the readiness line.
    let dir = tempfile::tempdir().unwrap();
    let token = format!("sidecar-test-token-{}", "t".repeat(32));
    let environ = environment(
        dir.path(),
        &[
            ("BENTO_RUNTIME_MODE", "desktop"),
            ("BENTO_DESKTOP_ORIGIN", "bento://app"),
            ("BENTO_DESKTOP_API_TOKEN", &token),
        ],
    );
    let mut child = sidecar(&["api", "--migrate"], &environ, dir.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut first = String::new();
    stdout.read_line(&mut first).unwrap();
    let _ = child.kill();
    let output = child.wait_with_output().unwrap();
    assert!(
        first.starts_with(READY_PREFIX),
        "stdout starts with the readiness line: {first:?}"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("bento-sidecar: database migrations applied in "),
        "{stderr}"
    );
    let database = dir.path().join("data").join("db").join("bento.sqlite3");
    assert_eq!(current_revision(&database).as_deref(), Some(head_revision()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn desktop_api_sidecar_reports_the_port_it_bound_and_requires_the_token() {
    let dir = tempfile::tempdir().unwrap();
    let token = format!("sidecar-test-token-{}", "x".repeat(32));
    let environ = environment(
        dir.path(),
        &[
            ("BENTO_RUNTIME_MODE", "desktop"),
            ("BENTO_DESKTOP_ORIGIN", "bento://app"),
            ("BENTO_DESKTOP_API_TOKEN", &token),
        ],
    );
    assert_eq!(run(&["migrate"], &environ, dir.path()).code, 0);
    let (api, port) = start_api(&["api"], &environ, dir.path());
    let base = format!("http://127.0.0.1:{port}/api/desktop/readiness");
    let client = reqwest::Client::new();
    let anonymous = client.get(&base).header("origin", "bento://app").send().await.unwrap();
    assert_eq!(anonymous.status(), 401);
    let ready = client
        .get(&base)
        .header("origin", "bento://app")
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(ready.status(), 200);
    assert_eq!(ready.json::<Value>().await.unwrap()["status"], "ready");
    // The token was only ever in the initial environment block, never in argv.
    assert_not_in_cmdline(&api, &token);
}

#[test]
fn desktop_api_refuses_a_caller_chosen_port_or_a_non_loopback_bind() {
    let dir = tempfile::tempdir().unwrap();
    let desktop = [
        ("BENTO_RUNTIME_MODE", "desktop"),
        ("BENTO_DESKTOP_ORIGIN", "bento://app"),
    ];
    let environ = environment(dir.path(), &desktop);
    let port = run(&["api", "--port", "43127"], &environ, dir.path());
    assert_ne!(port.code, 0);
    assert!(port.stderr.contains("ephemeral port"), "{}", port.stderr);
    let mut wide = desktop.to_vec();
    wide.push(("HOST", "0.0.0.0"));
    let wide = run(&["api"], &environment(dir.path(), &wide), dir.path());
    assert_ne!(wide.code, 0);
    assert!(wide.stderr.contains("loopback"), "{}", wide.stderr);
}

#[test]
fn desktop_api_startup_failure_announces_nothing_and_fails_the_process() {
    let dir = tempfile::tempdir().unwrap();
    // The data directory is a regular file: the API cannot start.
    let blocked = dir.path().join("data");
    std::fs::write(&blocked, "not a directory").unwrap();
    let token = format!("sidecar-test-token-{}", "f".repeat(32));
    let environ = environment(
        dir.path(),
        &[
            ("BENTO_RUNTIME_MODE", "desktop"),
            ("BENTO_DESKTOP_ORIGIN", "bento://app"),
            ("BENTO_DESKTOP_API_TOKEN", &token),
        ],
    );
    let failed = run(&["api", "--migrate"], &environ, dir.path());
    assert_ne!(failed.code, 0, "{}", failed.stderr);
    assert!(!failed.stdout.contains(READY_PREFIX.trim()), "{}", failed.stdout);
}

#[test]
fn headless_ephemeral_api_refuses_a_port_or_non_loopback_host() {
    let dir = tempfile::tempdir().unwrap();
    for (host, args, message) in [
        ("127.0.0.1", vec!["api", "--ephemeral", "--port", "43127"], "--port"),
        ("0.0.0.0", vec!["api", "--ephemeral"], "loopback"),
        (
            "127.0.0.1",
            vec!["api", "--ephemeral", "--host", "localhost"],
            "loopback",
        ),
    ] {
        let refused = run(&args, &environment(dir.path(), &[("HOST", host)]), dir.path());
        assert_ne!(refused.code, 0, "{args:?}");
        assert!(refused.stderr.contains(message), "{args:?}: {}", refused.stderr);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn headless_ephemeral_api_announces_its_port_and_requires_the_api_token() {
    let dir = tempfile::tempdir().unwrap();
    let token = format!("headless-test-token-{}", "y".repeat(32));
    let environ = environment(dir.path(), &[("BENTO_API_TOKEN", &token)]);
    assert_eq!(run(&["migrate"], &environ, dir.path()).code, 0);
    let (api, port) = start_api(&["api", "--ephemeral"], &environ, dir.path());
    let health = format!("http://127.0.0.1:{port}/api/health");
    let client = reqwest::Client::new();
    let rejected = client.get(&health).send().await.unwrap();
    assert_eq!(rejected.status(), 401);
    assert_eq!(
        rejected
            .headers()
            .get("www-authenticate")
            .and_then(|value| value.to_str().ok()),
        Some("Bearer")
    );
    assert_eq!(
        rejected.json::<Value>().await.unwrap()["error"]["code"],
        "api_token_required"
    );
    assert_eq!(
        client.get(&health).bearer_auth(&token).send().await.unwrap().status(),
        200
    );
    assert_not_in_cmdline(&api, &token);
}

#[test]
fn model_file_probe_reads_the_custom_model_path() {
    let dir = tempfile::tempdir().unwrap();
    let model = dir.path().join("own.gguf");
    std::fs::write(&model, b"GGUF").unwrap();
    let environ = environment(dir.path(), &[("BENTO_CUSTOM_MODEL_PATH", &model.to_string_lossy())]);
    let probed = run(&["probe", "model-file"], &environ, dir.path());
    assert_eq!(probed.code, 0, "{}", probed.stderr);
    assert_eq!(
        serde_json::from_str::<Value>(probed.stdout.trim()).unwrap(),
        json!({"probe": "model-file", "status": "ok"})
    );
    assert!(
        !probed.stdout.contains(&*model.to_string_lossy()),
        "the path stays private"
    );
}

#[test]
fn model_file_probe_fails_without_a_configured_path() {
    let dir = tempfile::tempdir().unwrap();
    let probed = run(&["probe", "model-file"], &environment(dir.path(), &[]), dir.path());
    assert_eq!(probed.code, 1, "{}", probed.stderr);
    assert_eq!(
        serde_json::from_str::<Value>(probed.stdout.trim()).unwrap(),
        json!({"code": "not_readable", "probe": "model-file", "status": "failed"})
    );
}

/// The runtime probe: machine-readable and free of secrets and paths.
#[test]
fn runtime_probe_is_machine_readable_and_secret_free() {
    let dir = tempfile::tempdir().unwrap();
    let secret = "must-not-appear";
    let environ = environment(dir.path(), &[("TELEGRAM_API_HASH", secret)]);
    let probed = run(&["probe", "runtime"], &environ, dir.path());
    assert_eq!(probed.code, 0, "{}", probed.stderr);
    let line: Value = serde_json::from_str(probed.stdout.trim()).unwrap();
    assert_eq!(line["probe"], "runtime");
    assert_eq!(line["status"], "ok");
    assert!(line["version"].as_str().is_some_and(|version| !version.is_empty()));
    assert!(!probed.stdout.contains(secret));
    assert!(!probed.stdout.contains(&*dir.path().to_string_lossy()));
}

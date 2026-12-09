//! The profile daemon as real processes:
//! the `daemon run` supervisor, `daemon start/stop` and auto-start, the PID lock, the caller's `.env`, and the
//! service file commands. Each test drives the built `bento` executable with an isolated `BENTO_HOME` on local
//! storage; nothing leaves 127.0.0.1.
//!
//! The unit-level daemon tests (desktop data directory, daemon environment, systemd/launchd files, Windows refusal)
//! are in `src/daemon.rs`. `test_daemon_children_run_in_the_profile_folder` has no Rust counterpart: the Rust
//! supervisor hosts the API and worker in-process, and the spawned daemon itself runs in the profile folder
//! (`daemon_ignores_the_callers_dotenv` checks the effect).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

use bento_cli::daemon::stop_daemon;
use bento_cli::profiles::{Endpoint, Profile, read_endpoint};

const BENTO: &str = env!("CARGO_BIN_EXE_bento");
const SETTING_ENV: &[&str] = &["DATA_DIR", "API_PORT", "HOST", "STORAGE_BACKEND", "ENVIRONMENT"];

fn base_environ(root: &Path, extra: &[(&str, &str)]) -> HashMap<String, String> {
    let mut environ: HashMap<String, String> = std::env::vars()
        .filter(|(key, _)| !key.starts_with("BENTO_") && !SETTING_ENV.contains(&key.as_str()))
        .collect();
    for (key, value) in [
        ("BENTO_HOME", root.join("home").to_string_lossy().into_owned()),
        (
            "BENTO_DESKTOP_USER_DATA",
            root.join("no-desktop").to_string_lossy().into_owned(),
        ),
        ("BENTO_LANG", "en".to_string()),
        ("STORAGE_BACKEND", "local".to_string()),
        ("OCR_PROVIDER", "disabled".to_string()),
        ("EMBEDDINGS_PROVIDER", "disabled".to_string()),
    ] {
        environ.insert(key.to_string(), value);
    }
    for (key, value) in extra {
        environ.insert(key.to_string(), value.to_string());
    }
    environ
}

fn command(args: &[&str], environ: &HashMap<String, String>, cwd: Option<&Path>) -> Command {
    let mut command = Command::new(BENTO);
    command.args(args).env_clear().envs(environ);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    command
}

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Run {
    fn json(&self) -> Value {
        serde_json::from_str(self.stdout.trim()).unwrap_or(Value::Null)
    }

    fn error(&self) -> Value {
        self.stderr
            .lines()
            .rev()
            .find_map(|line| serde_json::from_str::<Value>(line).ok())
            .and_then(|document| document.get("error").cloned())
            .unwrap_or(Value::Null)
    }
}

fn invoke_in(args: &[&str], environ: &HashMap<String, String>, cwd: Option<&Path>) -> Run {
    let Output { status, stdout, stderr } = command(args, environ, cwd)
        .stdin(Stdio::null())
        .output()
        .expect("run bento");
    Run {
        code: status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    }
}

fn invoke(args: &[&str], environ: &HashMap<String, String>) -> Run {
    invoke_in(args, environ, None)
}

fn wait_for<T>(timeout: Duration, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out");
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn profile(root: &Path, name: &str) -> Profile {
    Profile::load(name, &root.join("home")).unwrap()
}

/// Stops the profile daemon whatever happened in the test.
struct StopOnDrop(Vec<String>, HashMap<String, String>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        let mut args: Vec<&str> = self.0.iter().map(String::as_str).collect();
        args.extend(["daemon", "stop", "--json"]);
        let _ = invoke(&args, &self.1);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn daemon_run_writes_the_endpoint_serves_with_token_and_cleans_up() {
    let dir = tempfile::tempdir().unwrap();
    let environ = base_environ(dir.path(), &[]);
    let profile = profile(dir.path(), "default");
    let mut supervisor: Child = command(&["daemon", "run"], &environ, None)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn the supervisor");
    let checks = std::panic::AssertUnwindSafe(async {
        let endpoint: Endpoint = wait_for(Duration::from_secs(60), || read_endpoint(&profile.endpoint_file()));
        assert_eq!(endpoint.kind, "daemon");
        let token = endpoint.token.clone().expect("a token");
        assert_eq!(endpoint.pid, Some(i64::from(supervisor.id())));
        assert!(token.len() >= 32);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(profile.endpoint_file()).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let health = reqwest::Client::new()
            .get(format!("{}/api/health", endpoint.url))
            .bearer_auth(&token)
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .unwrap();
        assert_eq!(health.status(), 200);
        assert_eq!(health.json::<Value>().await.unwrap()["storage_backend"], "local");
        // The token never reaches the logs.
        let logs: String = std::fs::read_dir(profile.logs_dir())
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.path())
                    .filter(|path| path.extension().is_some_and(|extension| extension == "log"))
                    .map(|path| String::from_utf8_lossy(&std::fs::read(path).unwrap_or_default()).into_owned())
                    .collect()
            })
            .unwrap_or_default();
        assert!(!logs.contains(&token), "the token reached the logs");

        let second = invoke(&["daemon", "run", "--json"], &environ);
        assert_eq!(second.code, 4, "{}", second.stderr);
        assert!(second.stderr.contains("daemon_already_running"), "{}", second.stderr);

        let status = invoke(&["daemon", "status", "--json"], &environ);
        assert_eq!(status.json()["running"], true, "{}", status.stdout);
        assert_eq!(status.json()["healthy"], true, "{}", status.stdout);
        // Authenticated requests through the endpoint file.
        let listing = invoke(&["trash", "--json"], &environ);
        assert_eq!(listing.code, 0, "{}", listing.stderr);
        assert_eq!(listing.json()["items"], serde_json::json!([]));
    });
    let outcome = futures::FutureExt::catch_unwind(checks).await;
    let stopped = stop_daemon(&profile, 30.0).await;
    let exit = wait_for(Duration::from_secs(30), || supervisor.try_wait().unwrap());
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
    assert!(stopped);
    assert_eq!(exit.code(), Some(0));
    assert!(!profile.endpoint_file().exists() && !profile.pid_file().exists());
}

#[test]
fn daemon_start_auto_start_and_stop() {
    let dir = tempfile::tempdir().unwrap();
    let environ = base_environ(dir.path(), &[]);
    let no_start = invoke(&["--profile", "work", "ls", "--no-start", "--json"], &environ);
    assert_eq!(no_start.code, 5, "{}", no_start.stderr);
    assert_eq!(no_start.error()["code"], "daemon_not_running");
    {
        let _stop = StopOnDrop(vec!["--profile".into(), "work".into()], environ.clone());
        // Any command starts the profile daemon when nothing is running.
        let made = invoke(&["--profile", "work", "mkdir", "-p", "/Fotos", "--json"], &environ);
        assert_eq!(made.code, 0, "{}", made.stderr);
        let status = invoke(&["--profile", "work", "status", "--json"], &environ);
        assert_eq!(status.code, 0, "{}", status.stderr);
        assert_eq!(status.json()["target"]["kind"], "daemon");
        assert_eq!(status.json()["target"]["profile"], "work");
        let again = invoke(&["--profile", "work", "daemon", "start", "--json"], &environ);
        assert_eq!(again.code, 0, "{}", again.stderr);
        assert_eq!(again.json()["running"], true);
        let stop = invoke(&["--profile", "work", "daemon", "stop", "--json"], &environ);
        assert_eq!(stop.code, 0, "{}", stop.stderr);
        assert_eq!(stop.json()["stopped"], true);
    }
    let status = invoke(&["--profile", "work", "daemon", "status", "--json"], &environ);
    assert_eq!(status.json()["running"], false);
    let stop = invoke(&["--profile", "work", "daemon", "stop", "--json"], &environ);
    assert_eq!(stop.json()["stopped"], false);
}

#[test]
fn daemon_ignores_the_callers_dotenv() {
    // Headless settings read `.env` from the working directory; the caller's project folder must not leak in.
    let dir = tempfile::tempdir().unwrap();
    let project: PathBuf = dir.path().join("project");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join(".env"), "WORKER_CONCURRENCY=3\n").unwrap();
    let environ = base_environ(dir.path(), &[]);
    let _stop = StopOnDrop(Vec::new(), environ.clone());
    let started = invoke_in(&["daemon", "start", "--json"], &environ, Some(&project));
    assert_eq!(started.code, 0, "{}", started.stderr);
    let setting = invoke_in(
        &["settings", "get", "worker_concurrency", "--json"],
        &environ,
        Some(&project),
    );
    assert_eq!(setting.code, 0, "{}", setting.stderr);
    assert_eq!(setting.json()["value"], 1);
    assert_eq!(setting.json()["locked"], false);
}

#[cfg(target_os = "linux")]
#[test]
fn service_install_and_uninstall_commands() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("cfg");
    let environ = base_environ(dir.path(), &[("XDG_CONFIG_HOME", &config.to_string_lossy())]);
    let installed = invoke(&["daemon", "install-service", "--json"], &environ);
    assert_eq!(installed.code, 0, "{}", installed.stderr);
    let path = PathBuf::from(installed.json()["path"].as_str().unwrap());
    assert!(path.is_file());
    let removed = invoke(&["daemon", "uninstall-service", "--json"], &environ);
    assert_eq!(removed.json()["removed"], true, "{}", removed.stderr);
    assert!(!path.exists());
}

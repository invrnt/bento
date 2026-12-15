//! `bento upgrade` (alias `bento update`): replace this CLI with the latest published release.
//!
//! The CLI is installed by `scripts/install/install.sh` (Linux, macOS), `scripts/install/install.ps1` (Windows) or
//! the `.deb` package. An upgrade reuses the same installer, pinned to the release's tag, so it checks the release
//! signature and the archive's SHA-256 exactly like a first install, and installs into the same folder this `bento`
//! runs from. A `.deb` install runs the same installer in its `.deb` mode (`BENTO_CLI_PACKAGE=deb`: download, verify,
//! then `sudo apt-get install`) when there is a terminal for the password; without one, and for a build that no
//! installer made, it gets the command to run instead. On a terminal the installer shows a download progress bar.
//!
//! Windows cannot replace a running `bento.exe`, so there the installer runs in a new PowerShell window that first
//! waits for this process to exit (and for the daemon of this profile, which it stops, to restart it afterwards).

use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::app::cli_version;
use crate::catalog::{ArgOptions, Command, arg};
use crate::commands::common::truthy;
use crate::context::Context;
use crate::daemon::daemon_status;
use crate::errors::{CliError, EXIT_UNREACHABLE, EXIT_USAGE};
use crate::output::Output;

const REPOSITORY: &str = "invrnt/bento";
/// Where the `.deb` package installs the CLI (`scripts/install/build_deb.sh`).
const DEB_PREFIX: &str = "/opt/bento-cli";
const HTTP_TIMEOUT: Duration = Duration::from_secs(60);
pub const INSTALL_SH: &str =
    "curl -fsSL https://raw.githubusercontent.com/invrnt/bento/main/scripts/install/install.sh | sh";
pub const INSTALL_PS1: &str =
    "irm https://raw.githubusercontent.com/invrnt/bento/main/scripts/install/install.ps1 | iex";

/// How the running `bento` was installed, from where its executable lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallMethod {
    /// `install.sh` / `install.ps1`: `<install_dir>/app/bento[.exe]`.
    Script { install_dir: PathBuf },
    /// The `.deb` package (`/opt/bento-cli/bento`).
    Deb,
    /// A development build or a copy made by hand.
    Unknown,
}

impl InstallMethod {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Script { .. } => "script",
            Self::Deb => "deb",
            Self::Unknown => "unknown",
        }
    }
}

pub fn detect_install(exe: &Path) -> InstallMethod {
    if exe.starts_with(DEB_PREFIX) {
        return InstallMethod::Deb;
    }
    let named_bento = exe
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("bento") || name.eq_ignore_ascii_case("bento.exe"));
    let app = exe.parent();
    let in_app_dir = app
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .is_some_and(|name| name == "app");
    match app.and_then(Path::parent) {
        Some(install_dir) if named_bento && in_app_dir => InstallMethod::Script {
            install_dir: install_dir.to_path_buf(),
        },
        _ => InstallMethod::Unknown,
    }
}

/// `v0.4.5` → `0.4.5`; `None` for anything an installer would reject.
pub fn normalize_version(text: &str) -> Option<String> {
    let version = text.trim().trim_start_matches('v');
    let valid = version.starts_with(|ch: char| ch.is_ascii_digit())
        && version
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '+' | '-'));
    valid.then(|| version.to_string())
}

/// Numeric comparison of `X.Y.Z`; a pre-release (`1.2.0-rc.1`) sorts before its release.
pub fn compare_versions(left: &str, right: &str) -> Ordering {
    fn parts(text: &str) -> (Vec<u64>, bool) {
        let core = text.split('+').next().unwrap_or_default();
        let (numbers, pre) = match core.split_once('-') {
            Some((numbers, _)) => (numbers, true),
            None => (core, false),
        };
        let mut values: Vec<u64> = numbers
            .split('.')
            .map(|part| {
                let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
                digits.parse().unwrap_or(0)
            })
            .collect();
        values.resize(values.len().max(3), 0);
        (values, pre)
    }
    let (left_numbers, left_pre) = parts(left);
    let (right_numbers, right_pre) = parts(right);
    left_numbers.cmp(&right_numbers).then_with(|| right_pre.cmp(&left_pre))
}

fn http_client() -> Result<reqwest::Client, CliError> {
    reqwest::Client::builder()
        .user_agent(format!("bento-cli/{}", cli_version()))
        .timeout(HTTP_TIMEOUT)
        .build()
        .map_err(|error| unreachable_error(&error.to_string()))
}

fn unreachable_error(reason: &str) -> CliError {
    let mut details = Map::new();
    details.insert("reason".into(), json!(reason));
    CliError::new(
        "upgrade_unreachable",
        "Could not reach the Bento releases",
        details,
        Some(EXIT_UNREACHABLE),
    )
}

async fn get_text(client: &reqwest::Client, url: &str) -> Result<String, CliError> {
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|error| unreachable_error(&error.to_string()))?;
    if !response.status().is_success() {
        return Err(unreachable_error(&format!(
            "{url}: HTTP {}",
            response.status().as_u16()
        )));
    }
    response
        .text()
        .await
        .map_err(|error| unreachable_error(&error.to_string()))
}

/// The version to install: the one asked for, else what `BENTO_CLI_BASE_URL/VERSION` says, else the latest
/// GitHub release (the same sources the installers use).
async fn target_version(ctx: &Context, client: &reqwest::Client) -> Result<String, CliError> {
    if let Some(asked) = ctx.flag_str("release") {
        return normalize_version(&asked).ok_or_else(|| invalid_version(&asked));
    }
    let text = match ctx.environ.get("BENTO_CLI_BASE_URL").filter(|base| !base.is_empty()) {
        Some(base) => get_text(client, &format!("{}/VERSION", base.trim_end_matches('/'))).await?,
        None => {
            let body = get_text(
                client,
                &format!("https://api.github.com/repos/{REPOSITORY}/releases/latest"),
            )
            .await?;
            let release: Value = serde_json::from_str(&body).map_err(|error| unreachable_error(&error.to_string()))?;
            release
                .get("tag_name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        }
    };
    normalize_version(&text).ok_or_else(|| unreachable_error(&format!("no valid release version ({text:?})")))
}

fn invalid_version(text: &str) -> CliError {
    let mut details = Map::new();
    details.insert("version".into(), json!(text));
    CliError::new(
        "usage_error",
        &format!("Invalid version '{text}'"),
        details,
        Some(EXIT_USAGE),
    )
}

/// Where the installer script for `version` is downloaded from: the tagged copy in the repository, so an upgrade
/// to an older or newer release runs that release's installer. `BENTO_CLI_INSTALLER_URL` overrides it (mirrors,
/// tests).
fn installer_url(ctx: &Context, version: &str, windows: bool) -> String {
    if let Some(url) = ctx.environ.get("BENTO_CLI_INSTALLER_URL").filter(|url| !url.is_empty()) {
        return url.clone();
    }
    let file = if windows { "install.ps1" } else { "install.sh" };
    format!("https://raw.githubusercontent.com/{REPOSITORY}/v{version}/scripts/install/{file}")
}

fn deb_arch() -> &'static str {
    if std::env::consts::ARCH == "aarch64" {
        "arm64"
    } else {
        "amd64"
    }
}

/// The command a person runs to upgrade an install `bento upgrade` cannot replace itself.
pub fn manual_command(method: &InstallMethod, version: &str) -> String {
    match method {
        InstallMethod::Deb => {
            let arch = deb_arch();
            format!(
                "curl -fLO https://github.com/{REPOSITORY}/releases/download/v{version}/bento-cli_{version}_{arch}.deb && sudo apt install ./bento-cli_{version}_{arch}.deb"
            )
        }
        _ if cfg!(windows) => INSTALL_PS1.to_string(),
        _ => INSTALL_SH.to_string(),
    }
}

/// A private scratch folder for the downloaded installer.
fn scratch_dir() -> Result<PathBuf, CliError> {
    let dir = std::env::temp_dir().join(format!("bento-upgrade-{}", uuid::Uuid::new_v4().simple()));
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&dir).map_err(|error| failed(&error.to_string()))?;
    Ok(dir)
}

fn failed(reason: &str) -> CliError {
    let mut details = Map::new();
    details.insert("reason".into(), json!(reason));
    CliError::new("upgrade_failed", "The upgrade did not finish", details, Some(1))
}

/// PowerShell single-quoted literal.
fn ps_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// The script the new PowerShell window runs on Windows: wait for this `bento.exe` to exit, run the release's
/// `install.ps1` into the same folder, start the daemon again when it was running, and keep the window open.
pub struct WindowsPlan<'a> {
    pub pid: u32,
    pub version: &'a str,
    pub install_dir: &'a Path,
    pub installer: &'a Path,
    pub work: &'a Path,
    pub exe: &'a Path,
    pub restart_profile: Option<&'a str>,
    pub press_enter: &'a str,
}

pub fn windows_script(plan: &WindowsPlan) -> String {
    let restart = match plan.restart_profile {
        Some(profile) => format!(
            "if ($ok) {{ & {} --profile {} daemon start }}\n",
            ps_quote(&plan.exe.to_string_lossy()),
            ps_quote(profile)
        ),
        None => String::new(),
    };
    format!(
        "$ErrorActionPreference = 'Stop'\n\
         Wait-Process -Id {pid} -Timeout 120 -ErrorAction SilentlyContinue\n\
         $env:BENTO_CLI_VERSION = {version}\n\
         $env:BENTO_INSTALL_DIR = {dir}\n\
         $ok = $true\n\
         try {{ & {installer} }} catch {{ Write-Host $_ -ForegroundColor Red; $ok = $false }}\n\
         {restart}\
         Remove-Item -Recurse -Force {work} -ErrorAction SilentlyContinue\n\
         Read-Host {press_enter} | Out-Null\n",
        pid = plan.pid,
        version = ps_quote(plan.version),
        dir = ps_quote(&plan.install_dir.to_string_lossy()),
        installer = ps_quote(&plan.installer.to_string_lossy()),
        work = ps_quote(&plan.work.to_string_lossy()),
        press_enter = ps_quote(plan.press_enter),
    )
}

fn render(out: &mut Output, doc: &Value) {
    let t = out.t;
    let text = |key: &str| doc.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
    let params = [("current", text("current")), ("latest", text("latest"))];
    match text("status").as_str() {
        "up_to_date" => out.line(&t.t_with("upgrade.up_to_date", &params)),
        "available" => {
            out.line(&t.t_with("upgrade.available", &params));
            out.line(&t.t("upgrade.run_upgrade"));
        }
        "manual" => {
            let key = if text("method") == "deb" {
                "upgrade.manual_deb"
            } else {
                "upgrade.manual_unknown"
            };
            out.line(&t.t_with(key, &params));
            out.line(&format!("  {}", text("command")));
        }
        "started" => out.line(&t.t_with("upgrade.started_window", &params)),
        _ => {
            out.line(&t.t_with("upgrade.done", &params));
            if doc.get("daemon_running").is_some_and(truthy) {
                out.line(&t.t("upgrade.restart_daemon"));
            }
        }
    }
}

pub async fn upgrade(ctx: &mut Context) -> Result<i32, CliError> {
    let current = cli_version().to_string();
    let client = http_client()?;
    let latest = target_version(ctx, &client).await?;
    let explicit = ctx.flag("release").is_some();
    let exe = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .unwrap_or_default();
    let method = detect_install(&exe);
    let newer = compare_versions(&latest, &current) == Ordering::Greater;
    let mut doc = Map::new();
    doc.insert("current".into(), json!(current));
    doc.insert("latest".into(), json!(latest));
    doc.insert("method".into(), json!(method.name()));
    doc.insert("update_available".into(), json!(newer));

    if ctx.flag_bool("check") || (!explicit && !newer) {
        let status = if newer { "available" } else { "up_to_date" };
        doc.insert("status".into(), json!(status));
        ctx.out.result(&Value::Object(doc), render);
        return Ok(0);
    }

    let windows = cfg!(windows);
    let install_dir = match &method {
        InstallMethod::Script { install_dir } => Some(install_dir.clone()),
        InstallMethod::Deb if !windows && can_ask_password() => None,
        other => return Ok(manual(ctx, doc, other, &latest)),
    };

    let url = installer_url(ctx, &latest, windows);
    let script = get_text(&client, &url).await?;
    if install_dir.is_none() && !supports_deb(&script) {
        // That release's installer predates its .deb mode.
        return Ok(manual(ctx, doc, &method, &latest));
    }
    let daemon_running = daemon_status(&ctx.profile).await.get("running").is_some_and(truthy);
    doc.insert("daemon_running".into(), json!(daemon_running));
    let work = scratch_dir()?;
    let installer = work.join(if windows { "install.ps1" } else { "install.sh" });
    std::fs::write(&installer, script).map_err(|error| failed(&error.to_string()))?;
    ctx.out.note(&ctx.t.t_with(
        "upgrade.installing",
        &[("current", current.clone()), ("latest", latest.clone())],
    ));

    let Some(install_dir) = install_dir else {
        let result = run_unix_installer(ctx, &installer, &latest, Target::Deb);
        let _ = std::fs::remove_dir_all(&work);
        result?;
        doc.insert("status".into(), json!("upgraded"));
        ctx.out.result(&Value::Object(doc), render);
        return Ok(0);
    };

    if windows {
        if daemon_running {
            crate::daemon::stop_daemon(&ctx.profile, ctx.timeout().max(20.0)).await;
        }
        let press_enter = ctx.t.t("upgrade.press_enter");
        let profile = ctx.profile.name.clone();
        let plan = WindowsPlan {
            pid: std::process::id(),
            version: &latest,
            install_dir: &install_dir,
            installer: &installer,
            work: &work,
            exe: &exe,
            restart_profile: daemon_running.then_some(profile.as_str()),
            press_enter: &press_enter,
        };
        let runner = work.join("upgrade.ps1");
        std::fs::write(&runner, windows_script(&plan)).map_err(|error| failed(&error.to_string()))?;
        spawn_windows(&runner)?;
        doc.insert("status".into(), json!("started"));
        ctx.out.result(&Value::Object(doc), render);
        return Ok(0);
    }

    let result = run_unix_installer(ctx, &installer, &latest, Target::Folder(&install_dir));
    let _ = std::fs::remove_dir_all(&work);
    result?;
    doc.insert("status".into(), json!("upgraded"));
    ctx.out.result(&Value::Object(doc), render);
    Ok(0)
}

fn manual(ctx: &mut Context, mut doc: Map<String, Value>, method: &InstallMethod, latest: &str) -> i32 {
    doc.insert("status".into(), json!("manual"));
    doc.insert("command".into(), json!(manual_command(method, latest)));
    ctx.out.result(&Value::Object(doc), render);
    0
}

/// `sudo` needs a terminal to ask for the password (root needs none).
fn can_ask_password() -> bool {
    crate::output::is_tty_stdin() || running_as_root()
}

#[cfg(unix)]
fn running_as_root() -> bool {
    std::process::Command::new("id")
        .arg("-u")
        .output()
        .is_ok_and(|output| String::from_utf8_lossy(&output.stdout).trim() == "0")
}

#[cfg(not(unix))]
fn running_as_root() -> bool {
    false
}

/// Whether a release's `install.sh` knows `BENTO_CLI_PACKAGE=deb` (0.4.7 and later).
pub fn supports_deb(script: &str) -> bool {
    script.contains("BENTO_CLI_PACKAGE")
}

/// Where the installer puts the new CLI.
pub enum Target<'a> {
    /// The `install.sh` folder this `bento` runs from.
    Folder(&'a Path),
    /// The release's `.deb`, through apt.
    Deb,
}

/// Environment for the release's `install.sh`.
pub fn installer_env(version: &str, target: &Target, progress: bool) -> Vec<(&'static str, String)> {
    let mut env = vec![("BENTO_CLI_VERSION", version.to_string())];
    match target {
        Target::Folder(dir) => env.push(("BENTO_INSTALL_DIR", dir.to_string_lossy().into_owned())),
        Target::Deb => env.push(("BENTO_CLI_PACKAGE", "deb".to_string())),
    }
    if progress {
        env.push(("BENTO_INSTALL_PROGRESS", "1".to_string()));
    }
    env
}

fn run_unix_installer(ctx: &Context, installer: &Path, version: &str, target: Target) -> Result<(), CliError> {
    let mut command = std::process::Command::new("sh");
    command.arg(installer);
    // The progress bar goes to stderr; only draw it where a person watches.
    let progress = crate::output::is_tty_stderr();
    command.envs(installer_env(version, &target, progress));
    if ctx.out.json_mode {
        // stdout carries one JSON document; the installer's progress goes to stderr.
        command.stdout(std::process::Stdio::from(std::io::stderr()));
    }
    let status = command.status().map_err(|error| failed(&error.to_string()))?;
    if status.success() {
        Ok(())
    } else {
        Err(failed(&format!("installer exited with {status}")))
    }
}

#[cfg(windows)]
fn spawn_windows(runner: &Path) -> Result<(), CliError> {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
    std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(runner)
        .creation_flags(CREATE_NEW_CONSOLE)
        .spawn()
        .map(|_| ())
        .map_err(|error| failed(&error.to_string()))
}

#[cfg(not(windows))]
fn spawn_windows(_runner: &Path) -> Result<(), CliError> {
    Err(failed("not on Windows"))
}

fn upgrade_command(name: &'static str, hidden: bool) -> Command {
    Command {
        path: vec![name],
        summary_en: "Update the bento CLI to the latest release",
        summary_es: "Actualiza la CLI de bento a la última versión",
        runnable: true,
        args: vec![
            arg(
                &["release"],
                "Version to install (default: the latest release)",
                "Versión que instalar (por defecto: la última publicada)",
                ArgOptions {
                    nargs: Some("?"),
                    metavar: Some("VERSION"),
                    ..Default::default()
                },
            ),
            arg(
                &["--check"],
                "Only say whether a newer version exists",
                "Solo indica si hay una versión más reciente",
                ArgOptions {
                    action: Some("store_true"),
                    ..Default::default()
                },
            ),
        ],
        output: "Upgrade",
        hidden,
        default_child: None,
    }
}

pub fn commands() -> Vec<Command> {
    vec![upgrade_command("upgrade", false), upgrade_command("update", true)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_the_install_method_from_the_executable_path() {
        assert_eq!(
            detect_install(Path::new("/home/jc/.local/share/bento-cli/app/bento")),
            InstallMethod::Script {
                install_dir: PathBuf::from("/home/jc/.local/share/bento-cli")
            }
        );
        assert_eq!(
            detect_install(Path::new("C:/Users/jc/AppData/Local/Bento CLI/app/bento.exe")),
            InstallMethod::Script {
                install_dir: PathBuf::from("C:/Users/jc/AppData/Local/Bento CLI")
            }
        );
        assert_eq!(detect_install(Path::new("/opt/bento-cli/bento")), InstallMethod::Deb);
        assert_eq!(
            detect_install(Path::new("/home/jc/bento/apps/engine/target/release/bento")),
            InstallMethod::Unknown
        );
        assert_eq!(detect_install(Path::new("/srv/app/other")), InstallMethod::Unknown);
    }

    #[test]
    fn compares_versions_numerically() {
        assert_eq!(compare_versions("0.4.10", "0.4.9"), Ordering::Greater);
        assert_eq!(compare_versions("0.4.5", "0.4.5"), Ordering::Equal);
        assert_eq!(compare_versions("0.5", "0.5.0"), Ordering::Equal);
        assert_eq!(compare_versions("1.0.0-rc.1", "1.0.0"), Ordering::Less);
        assert_eq!(compare_versions("0.3.9", "1.0.0"), Ordering::Less);
    }

    #[test]
    fn normalizes_versions_like_the_installers() {
        assert_eq!(normalize_version("v0.4.6"), Some("0.4.6".into()));
        assert_eq!(normalize_version(" 0.4.6\n"), Some("0.4.6".into()));
        assert_eq!(normalize_version("latest"), None);
        assert_eq!(normalize_version("0.4.6; rm -rf"), None);
        assert_eq!(normalize_version(""), None);
    }

    #[test]
    fn manual_command_for_deb_names_the_package() {
        let command = manual_command(&InstallMethod::Deb, "0.4.6");
        assert!(command.contains("releases/download/v0.4.6/bento-cli_0.4.6_"));
        assert!(command.contains("sudo apt install ./bento-cli_0.4.6_"));
    }

    #[test]
    fn windows_script_waits_installs_and_restarts_the_daemon() {
        let plan = WindowsPlan {
            pid: 4242,
            version: "0.4.6",
            install_dir: Path::new("C:\\Users\\O'Neil\\AppData\\Local\\Bento CLI"),
            installer: Path::new("C:\\Temp\\bento-upgrade-1\\install.ps1"),
            work: Path::new("C:\\Temp\\bento-upgrade-1"),
            exe: Path::new("C:\\Users\\O'Neil\\AppData\\Local\\Bento CLI\\app\\bento.exe"),
            restart_profile: Some("default"),
            press_enter: "Press Enter to close",
        };
        let script = windows_script(&plan);
        assert!(script.contains("Wait-Process -Id 4242"));
        assert!(script.contains("$env:BENTO_CLI_VERSION = '0.4.6'"));
        assert!(script.contains("$env:BENTO_INSTALL_DIR = 'C:\\Users\\O''Neil\\AppData\\Local\\Bento CLI'"));
        assert!(script.contains("& 'C:\\Temp\\bento-upgrade-1\\install.ps1'"));
        assert!(script.contains("--profile 'default' daemon start"));
        let without_daemon = windows_script(&WindowsPlan {
            restart_profile: None,
            ..plan
        });
        assert!(!without_daemon.contains("daemon start"));
    }

    #[test]
    fn installer_env_picks_the_folder_or_the_deb_and_the_progress_bar() {
        let folder = installer_env(
            "0.4.7",
            &Target::Folder(Path::new("/home/jc/.local/share/bento-cli")),
            true,
        );
        assert!(folder.contains(&("BENTO_CLI_VERSION", "0.4.7".to_string())));
        assert!(folder.contains(&("BENTO_INSTALL_DIR", "/home/jc/.local/share/bento-cli".to_string())));
        assert!(folder.contains(&("BENTO_INSTALL_PROGRESS", "1".to_string())));
        let deb = installer_env("0.4.7", &Target::Deb, false);
        assert!(deb.contains(&("BENTO_CLI_PACKAGE", "deb".to_string())));
        assert!(
            !deb.iter()
                .any(|(key, _)| *key == "BENTO_INSTALL_DIR" || *key == "BENTO_INSTALL_PROGRESS")
        );
    }

    #[test]
    fn deb_mode_needs_an_installer_that_knows_it() {
        assert!(supports_deb("PACKAGE=\"${BENTO_CLI_PACKAGE:-archive}\""));
        assert!(!supports_deb("ASSET=\"bento-cli-$VERSION-$OS-$ARCH.tar.gz\""));
    }

    #[test]
    fn update_is_a_hidden_alias_of_upgrade() {
        let all = commands();
        assert_eq!(all[0].path, vec!["upgrade"]);
        assert!(!all[0].hidden);
        assert_eq!(all[1].path, vec!["update"]);
        assert!(all[1].hidden);
        assert_eq!(all[0].args, all[1].args);
    }
}

//! Which Bento the CLI talks to (`architecture/cli-runtime.md` § Target resolution).

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use serde_json::{Map, Value, json};

use crate::client::{api_path, default_headers};
use crate::errors::{CliError, EXIT_UNREACHABLE};
use crate::profiles::{Endpoint, Profile, desktop_endpoint_path, pid_alive, read_endpoint};

pub const TARGETS: &[&str] = &["auto", "desktop", "daemon"];

/// `check(url, token)`: is that API healthy with that token?
pub type HealthCheck = Arc<dyn Fn(String, Option<String>) -> BoxFuture<'static, bool> + Send + Sync>;
/// `start(profile, timeout)`: start the profile daemon and return its endpoint.
pub type StartDaemon = Arc<dyn Fn(Profile, f64) -> BoxFuture<'static, Result<Endpoint, CliError>> + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// url | desktop | daemon
    pub kind: String,
    pub url: String,
    pub token: Option<String>,
    pub endpoint: Option<Endpoint>,
    pub started: bool,
}

impl Target {
    pub fn public(&self) -> Value {
        let mut data = Map::new();
        data.insert("kind".into(), json!(self.kind));
        data.insert("url".into(), json!(self.url));
        data.insert("started".into(), json!(self.started));
        if let Some(endpoint) = &self.endpoint {
            if let Value::Object(public) = endpoint.public() {
                for (key, value) in public {
                    if key != "kind" && key != "url" {
                        data.insert(key, value);
                    }
                }
            }
        }
        Value::Object(data)
    }
}

#[derive(Debug, Clone)]
pub struct TargetOptions {
    pub target: String,
    pub api_url: Option<String>,
    pub api_token: Option<String>,
    pub profile: Option<Profile>,
    pub profile_explicit: bool,
    pub no_start: bool,
    pub start_timeout: f64,
}

impl Default for TargetOptions {
    fn default() -> Self {
        Self {
            target: "auto".into(),
            api_url: None,
            api_token: None,
            profile: None,
            profile_explicit: false,
            no_start: false,
            start_timeout: 60.0,
        }
    }
}

pub async fn health_ok(url: &str, token: Option<&str>, timeout: f64) -> bool {
    let Ok(client) = reqwest::Client::builder()
        .default_headers(default_headers(token, crate::app::cli_version()))
        .timeout(Duration::from_secs_f64(timeout.max(0.1)))
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
    else {
        return false;
    };
    let target = format!("{}{}", url.trim_end_matches('/'), api_path("/health"));
    match client.get(target).send().await {
        Ok(response) => response.status().as_u16() == 200,
        Err(_) => false,
    }
}

/// The default health check (3 s).
pub fn default_check() -> HealthCheck {
    Arc::new(|url: String, token: Option<String>| -> BoxFuture<'static, bool> {
        Box::pin(async move { health_ok(&url, token.as_deref(), 3.0).await })
    })
}

pub async fn live_endpoint(path: &Path, check: &HealthCheck) -> Option<Endpoint> {
    let endpoint = read_endpoint(path)?;
    if !pid_alive(endpoint.pid) {
        return None;
    }
    if !check(endpoint.url.clone(), endpoint.token.clone()).await {
        return None;
    }
    Some(endpoint)
}

pub async fn resolve_target(
    options: &TargetOptions,
    environ: &HashMap<String, String>,
    start_daemon: Option<StartDaemon>,
    check: Option<HealthCheck>,
) -> Result<Target, CliError> {
    let check = check.unwrap_or_else(default_check);
    let env_url = environ
        .get("BENTO_API_URL")
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    let api_url = options.api_url.clone().filter(|v| !v.is_empty()).or(env_url);
    if let Some(api_url) = api_url {
        let env_token = environ
            .get("BENTO_API_TOKEN")
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        let token = options.api_token.clone().filter(|v| !v.is_empty()).or(env_token);
        return Ok(Target {
            kind: "url".into(),
            url: api_url.trim_end_matches('/').to_string(),
            token,
            endpoint: None,
            started: false,
        });
    }

    let wants_desktop = options.target == "auto" || options.target == "desktop";
    if wants_desktop && !(options.target == "auto" && options.profile_explicit) {
        if let Some(desktop) = live_endpoint(&desktop_endpoint_path(environ), &check).await {
            return Ok(Target {
                kind: "desktop".into(),
                url: desktop.url.clone(),
                token: desktop.token.clone(),
                endpoint: Some(desktop),
                started: false,
            });
        }
        if options.target == "desktop" {
            return Err(CliError::from_json(
                "desktop_not_running",
                "The Bento desktop app is not running",
                json!({"endpoint_file": "cli-endpoint.json"}),
                Some(EXIT_UNREACHABLE),
            ));
        }
    }

    let Some(profile) = options.profile.clone() else {
        return Err(CliError::new(
            "unexpected_error",
            "a profile is required for daemon targets",
            Map::new(),
            Some(1),
        ));
    };
    if let Some(daemon) = live_endpoint(&profile.endpoint_file(), &check).await {
        return Ok(Target {
            kind: "daemon".into(),
            url: daemon.url.clone(),
            token: daemon.token.clone(),
            endpoint: Some(daemon),
            started: false,
        });
    }
    if options.no_start {
        return Err(CliError::from_json(
            "daemon_not_running",
            "Bento is not running for this profile",
            json!({"profile": profile.name, "next": "bento daemon start"}),
            Some(EXIT_UNREACHABLE),
        ));
    }
    let endpoint = match start_daemon {
        Some(start) => start(profile.clone(), options.start_timeout).await?,
        None => crate::daemon::start_daemon(&profile, options.start_timeout, environ).await?,
    };
    Ok(Target {
        kind: "daemon".into(),
        url: endpoint.url.clone(),
        token: endpoint.token.clone(),
        endpoint: Some(endpoint),
        started: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiles::write_private_json;
    use std::sync::Mutex;

    fn write_endpoint(path: &Path, port: u16, pid: i64, kind: &str) {
        write_private_json(
            path,
            &json!({"version": 1, "kind": kind, "url": format!("http://127.0.0.1:{port}"), "token": format!("tok-{kind}"), "pid": pid}),
        )
        .unwrap();
    }

    fn healthy(value: bool) -> HealthCheck {
        Arc::new(
            move |_url: String, _token: Option<String>| -> BoxFuture<'static, bool> { Box::pin(async move { value }) },
        )
    }

    #[tokio::test]
    async fn target_resolution_order() {
        let tmp = tempfile::tempdir().unwrap();
        let mut env = HashMap::new();
        env.insert(
            "BENTO_DESKTOP_USER_DATA".to_string(),
            tmp.path().join("desktop").display().to_string(),
        );
        let profile = Profile::load("default", &tmp.path().join("home")).unwrap();
        let desktop_file = tmp
            .path()
            .join("desktop")
            .join("bento-desktop")
            .join("cli-endpoint.json");
        let me = std::process::id() as i64;
        let dead = (1 << 22) + 12345;
        let started: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let record = started.clone();
        let start: StartDaemon = Arc::new(move |selected: Profile, _timeout: f64| {
            record.lock().unwrap().push(selected.name.clone());
            Box::pin(async move { Ok(Endpoint::new("daemon", "http://127.0.0.1:7777", Some("new"), Some(me))) })
        });
        let options = TargetOptions {
            profile: Some(profile.clone()),
            ..TargetOptions::default()
        };

        // 1. --api-url / BENTO_API_URL wins.
        let mut explicit_env = env.clone();
        explicit_env.insert("BENTO_API_URL".into(), "http://127.0.0.1:1".into());
        explicit_env.insert("BENTO_API_TOKEN".into(), "x".into());
        let explicit = resolve_target(&options, &explicit_env, None, Some(healthy(true)))
            .await
            .unwrap();
        assert_eq!((explicit.kind.as_str(), explicit.token.as_deref()), ("url", Some("x")));

        // 2. A live desktop app.
        write_endpoint(&desktop_file, 5001, me, "desktop");
        let desktop = resolve_target(&options, &env, Some(start.clone()), Some(healthy(true)))
            .await
            .unwrap();
        assert_eq!(desktop.kind, "desktop");
        assert_eq!(desktop.url, "http://127.0.0.1:5001");
        assert_eq!(desktop.token.as_deref(), Some("tok-desktop"));

        // --profile skips the desktop; --target daemon too.
        write_endpoint(&profile.endpoint_file(), 5002, me, "daemon");
        let explicit_profile = TargetOptions {
            profile_explicit: true,
            ..options.clone()
        };
        assert_eq!(
            resolve_target(&explicit_profile, &env, None, Some(healthy(true)))
                .await
                .unwrap()
                .kind,
            "daemon"
        );
        let daemon_only = TargetOptions {
            target: "daemon".into(),
            ..options.clone()
        };
        assert_eq!(
            resolve_target(&daemon_only, &env, None, Some(healthy(true)))
                .await
                .unwrap()
                .kind,
            "daemon"
        );

        // 3. A dead desktop PID falls back to the profile daemon.
        write_endpoint(&desktop_file, 5001, dead, "desktop");
        assert_eq!(
            resolve_target(&options, &env, None, Some(healthy(true)))
                .await
                .unwrap()
                .url,
            "http://127.0.0.1:5002"
        );

        // --target desktop never falls back.
        let desktop_only = TargetOptions {
            target: "desktop".into(),
            ..options.clone()
        };
        let error = resolve_target(&desktop_only, &env, None, Some(healthy(true)))
            .await
            .unwrap_err();
        assert_eq!((error.code.as_str(), error.exit_code), ("desktop_not_running", 5));

        // 4. Nothing alive: start the daemon, unless --no-start.
        write_endpoint(&profile.endpoint_file(), 5002, dead, "daemon");
        let no_start = TargetOptions {
            no_start: true,
            ..options.clone()
        };
        let error = resolve_target(&no_start, &env, None, Some(healthy(true)))
            .await
            .unwrap_err();
        assert_eq!((error.code.as_str(), error.exit_code), ("daemon_not_running", 5));
        let target = resolve_target(&options, &env, Some(start.clone()), Some(healthy(true)))
            .await
            .unwrap();
        assert!(target.started);
        assert_eq!(target.url, "http://127.0.0.1:7777");
        assert_eq!(*started.lock().unwrap(), vec!["default".to_string()]);

        // An unhealthy endpoint is not used either.
        write_endpoint(&profile.endpoint_file(), 5002, me, "daemon");
        resolve_target(&options, &env, Some(start.clone()), Some(healthy(false)))
            .await
            .unwrap();
        assert_eq!(
            *started.lock().unwrap(),
            vec!["default".to_string(), "default".to_string()]
        );
    }

    #[test]
    fn public_never_includes_the_token() {
        let target = Target {
            kind: "daemon".into(),
            url: "http://127.0.0.1:1".into(),
            token: Some("secret".into()),
            endpoint: Some(Endpoint::new("daemon", "http://127.0.0.1:1", Some("secret"), Some(4))),
            started: false,
        };
        let public = target.public();
        assert!(!public.to_string().contains("secret"));
        assert_eq!(public["pid"], 4);
    }
}

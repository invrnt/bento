//! Per-invocation state shared by command handlers: parsed flags, output, profile, and the lazily resolved API.

use std::collections::HashMap;

use serde_json::{Map, Value};

use crate::app::cli_version;
use crate::client::BentoClient;
use crate::errors::{CliError, confirmation_required};
use crate::i18n::Translator;
use crate::output::Output;
use crate::profiles::{Profile, cli_home};
use crate::target::{HealthCheck, StartDaemon, Target, TargetOptions, resolve_target};

pub struct Context {
    /// The argparse-like namespace: one key per `dest` (globals always present).
    pub args: Map<String, Value>,
    pub out: Output,
    pub t: Translator,
    pub environ: HashMap<String, String>,
    pub profile: Profile,
    pub profile_explicit: bool,
    start_daemon: Option<StartDaemon>,
    check: Option<HealthCheck>,
    client: Option<BentoClient>,
    target: Option<Target>,
    /// The space `--space` named, once looked up (`commands::space_scope`).
    pub space: Option<Value>,
}

/// The profile from `--profile`, then `BENTO_PROFILE`, then `default`; and whether it was chosen explicitly.
pub fn resolve_profile(
    args: &Map<String, Value>,
    environ: &HashMap<String, String>,
) -> Result<(Profile, bool), CliError> {
    let env_profile = environ
        .get("BENTO_PROFILE")
        .map(|v| v.trim().to_string())
        .unwrap_or_default();
    let flag_profile = args
        .get("profile")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .map(str::to_string);
    let profile_explicit = flag_profile.is_some() || !env_profile.is_empty();
    let profile_name = flag_profile
        .or_else(|| (!env_profile.is_empty()).then_some(env_profile))
        .unwrap_or_else(|| "default".to_string());
    let profile = Profile::load(&profile_name, &cli_home(environ))?;
    Ok((profile, profile_explicit))
}

impl Context {
    pub fn new(
        args: Map<String, Value>,
        out: Output,
        environ: HashMap<String, String>,
        start_daemon: Option<StartDaemon>,
        check: Option<HealthCheck>,
    ) -> Result<Self, CliError> {
        let (profile, profile_explicit) = resolve_profile(&args, &environ)?;
        Ok(Self::with_profile(
            args,
            out,
            environ,
            profile,
            profile_explicit,
            start_daemon,
            check,
        ))
    }

    pub fn with_profile(
        args: Map<String, Value>,
        out: Output,
        environ: HashMap<String, String>,
        profile: Profile,
        profile_explicit: bool,
        start_daemon: Option<StartDaemon>,
        check: Option<HealthCheck>,
    ) -> Self {
        let t = out.t;
        Self {
            args,
            out,
            t,
            environ,
            profile,
            profile_explicit,
            start_daemon,
            check,
            client: None,
            target: None,
            space: None,
        }
    }

    // Flags -----------------------------------------------------------------------------------

    /// The flag value; `None` when absent or null.
    pub fn flag(&self, name: &str) -> Option<&Value> {
        self.args.get(name).filter(|value| !value.is_null())
    }

    pub fn flag_str(&self, name: &str) -> Option<String> {
        match self.flag(name)? {
            Value::String(text) => Some(text.clone()),
            Value::Array(items) => items.first().and_then(Value::as_str).map(str::to_string),
            other => Some(other.to_string()),
        }
    }

    pub fn flag_bool(&self, name: &str) -> bool {
        match self.flag(name) {
            Some(Value::Bool(value)) => *value,
            Some(Value::Number(n)) => n.as_f64().is_some_and(|v| v != 0.0),
            Some(Value::String(text)) => !text.is_empty(),
            Some(Value::Array(items)) => !items.is_empty(),
            _ => false,
        }
    }

    pub fn flag_i64(&self, name: &str) -> Option<i64> {
        match self.flag(name)? {
            Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
            Value::String(text) => text.trim().parse().ok(),
            Value::Bool(flag) => Some(i64::from(*flag)),
            _ => None,
        }
    }

    pub fn flag_f64(&self, name: &str) -> Option<f64> {
        match self.flag(name)? {
            Value::Number(n) => n.as_f64(),
            Value::String(text) => text.trim().parse().ok(),
            _ => None,
        }
    }

    pub fn flag_list(&self, name: &str) -> Vec<String> {
        match self.flag(name) {
            Some(Value::Array(items)) => items
                .iter()
                .filter(|item| !item.is_null())
                .map(|item| match item {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                })
                .collect(),
            Some(Value::String(text)) => vec![text.clone()],
            Some(other) => vec![other.to_string()],
            None => Vec::new(),
        }
    }

    pub fn flag_strs(&self, name: &str) -> Vec<String> {
        self.flag_list(name)
    }

    pub fn timeout(&self) -> f64 {
        match self.flag_f64("timeout") {
            Some(value) if value != 0.0 => value,
            _ => 30.0,
        }
    }

    pub fn yes(&self) -> bool {
        self.flag_bool("yes")
    }

    // Target ----------------------------------------------------------------------------------

    pub fn target_options(&self, no_start: Option<bool>) -> TargetOptions {
        TargetOptions {
            target: self.flag_str("target").unwrap_or_else(|| "auto".into()),
            api_url: self.flag_str("api_url"),
            api_token: None,
            profile: Some(self.profile.clone()),
            profile_explicit: self.profile_explicit,
            no_start: no_start.unwrap_or_else(|| self.flag_bool("no_start")),
            start_timeout: self.timeout().max(60.0),
        }
    }

    pub async fn target(&mut self) -> Result<Target, CliError> {
        if let Some(target) = &self.target {
            return Ok(target.clone());
        }
        let options = self.target_options(None);
        let target = resolve_target(&options, &self.environ, self.start_daemon.clone(), self.check.clone()).await?;
        if target.started {
            let note = self
                .t
                .t_with("target.started", &[("profile", self.profile.name.clone())]);
            self.out.note(&note);
        }
        self.target = Some(target.clone());
        Ok(target)
    }

    /// The target without starting anything (for `version`, `doctor`).
    pub async fn try_target(&mut self) -> Option<Target> {
        let options = self.target_options(Some(true));
        resolve_target(&options, &self.environ, None, self.check.clone())
            .await
            .ok()
    }

    pub async fn api(&mut self) -> Result<BentoClient, CliError> {
        if let Some(client) = &self.client {
            return Ok(client.clone());
        }
        let target = self.target().await?;
        let client = self.client_for(&target);
        self.client = Some(client.clone());
        Ok(client)
    }

    pub fn client_for(&self, target: &Target) -> BentoClient {
        match BentoClient::new(&target.url, target.token.as_deref(), cli_version(), self.timeout()) {
            Ok(client) => client,
            // Building a reqwest client only fails on TLS backend initialisation; retry without a token
            // would not help, so fall back to a client that reports the target as unreachable on use.
            Err(_) => BentoClient::with_retries("http://127.0.0.1:0", None, cli_version(), self.timeout(), 0)
                .unwrap_or_else(|_| unreachable_client()),
        }
    }

    pub fn close(&mut self) {
        self.client = None;
    }

    // Confirmation ----------------------------------------------------------------------------

    /// Irreversible actions: `--yes`, or an explicit yes on a TTY; otherwise a usage error (exit 2).
    pub fn require_confirmation(&mut self, command: &str, question: &str) -> Result<(), CliError> {
        if self.yes() {
            return Ok(());
        }
        if !self.out.interactive() || self.out.json_mode {
            return Err(confirmation_required(command));
        }
        if !self.out.confirm(question, false)? {
            let mut details = Map::new();
            details.insert("command".into(), Value::String(command.to_string()));
            return Err(CliError::new("cancelled", "Cancelled", details, Some(1)));
        }
        Ok(())
    }
}

fn unreachable_client() -> BentoClient {
    // Last resort; `BentoClient::new` with no token and a fixed URL cannot fail in practice.
    BentoClient::with_retries("http://127.0.0.1:1", None, "0", 1.0, 0).expect("a plain reqwest client builds")
}

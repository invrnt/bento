//! Editable settings: the effective snapshot (policy > headless environment > saved > default), validation with a
//! restart plan, `.env` import preview and safe export. Values are `serde_json::Value`s with loose typing
//! (`coerce` parses integer and float literals, trims strings and accepts the boolean words).

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde_json::{Map, Value};

use bento_domain::errors::DomainError;
use bento_domain::settings::{
    EffectiveSetting, EffectiveSettingsSnapshot, FieldIssue, PersistedSettings, ProbeResult, PublicSettings,
    RestartPlan, SecretReferenceMutation, SettingApplyMode, SettingDefinition, SettingSource, SettingValueType,
    SettingsValidationResult,
};
use bento_domain::settings_registry::{
    LEGACY_CUSTOM_MODEL_PATH, MANAGED_MODEL_DIMS, SETTINGS_BY_ALIAS, SETTINGS_BY_KEY, SETTINGS_REGISTRY,
    embeddings_provider_choices, platform_default,
};
use bento_domain::smart_search::{EMBEDDINGS_PROVIDER_CHOICES, migrate_embeddings_provider};
use bento_ports::models::ModelCatalogPort;
use bento_ports::settings::SettingsRepositoryPort;

/// Rank of each apply mode; the restart plan takes the strongest one among the changed keys.
fn apply_rank(mode: &SettingApplyMode) -> u8 {
    match mode {
        SettingApplyMode::Live => 0,
        SettingApplyMode::RestartWorker => 1,
        SettingApplyMode::RestartServices => 2,
        SettingApplyMode::RestartApp => 3,
    }
}

/// The registry definition of `key`. Every key used here is in the registry (checked by its own tests).
fn definition(key: &str) -> &'static SettingDefinition {
    SETTINGS_BY_KEY
        .get(key)
        .unwrap_or_else(|| panic!("setting {key} is not in the registry"))
}

/// Whether `value` is one of `items` (works for `&[&str]`, `Vec<String>` and friends).
pub(crate) fn contains_str<I, S>(items: I, value: &str) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    items.into_iter().any(|item| item.as_ref() == value)
}

/// `value in choices` with tuple-membership semantics: only a string can be a member of a tuple of strings.
fn value_in_choices<I, S>(choices: I, value: &Value) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    match value {
        Value::String(text) => contains_str(choices, text),
        _ => false,
    }
}

fn some_value(value: Value) -> Option<Value> {
    if value.is_null() { None } else { Some(value) }
}

fn value_or_null(value: &Option<Value>) -> Value {
    value.clone().unwrap_or(Value::Null)
}

/// Truthiness of a JSON value (null, false, zero and empty values are false).
pub(crate) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// Display text of a JSON value (`True`, `2.0`, `None`, ...), the format stored and shown for settings.
pub fn display_str(value: &Value) -> String {
    match value {
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::String(text) => text.clone(),
        Value::Number(number) => {
            if number.is_i64() || number.is_u64() {
                number.to_string()
            } else {
                float_repr(number.as_f64().unwrap_or(0.0))
            }
        }
        other => other.to_string(),
    }
}

/// Float text (shortest round-trip digits) for the common cases (`2.0`, `0.5`, `1e+16`).
fn float_repr(value: f64) -> String {
    if value.is_nan() {
        return "nan".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 {
            "inf".to_string()
        } else {
            "-inf".to_string()
        };
    }
    if value == value.trunc() && value.abs() < 1e16 {
        return format!("{value:.1}");
    }
    let text = format!("{value}");
    if text.contains('e') || text.contains('.') {
        text
    } else {
        format!("{text}.0")
    }
}

/// `str(values.get(key) or default)`.
fn str_or(values: &HashMap<String, Value>, key: &str, default: &str) -> String {
    match values.get(key) {
        Some(value) if truthy(value) => display_str(value),
        _ => default.to_string(),
    }
}

/// General format `{value:g}`: six significant digits, trailing zeros removed.
pub fn format_g(value: f64) -> String {
    if value.is_nan() {
        return "nan".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 {
            "inf".to_string()
        } else {
            "-inf".to_string()
        };
    }
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0".to_string()
        } else {
            "0".to_string()
        };
    }
    let scientific = format!("{value:.5e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((scientific.as_str(), "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    if !(-4..6).contains(&exponent) {
        let mantissa = trim_fraction(mantissa);
        let sign = if exponent < 0 { '-' } else { '+' };
        return format!("{mantissa}e{sign}{:02}", exponent.abs());
    }
    let decimals = usize::try_from(5 - exponent).unwrap_or(0);
    trim_fraction(&format!("{value:.decimals$}"))
}

fn trim_fraction(text: &str) -> String {
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        text.to_string()
    }
}

/// `os.path.expanduser`: `~` and `~/...` use `HOME` (`USERPROFILE` on Windows); `~user` stays as is.
pub fn expand_user(path: &str) -> PathBuf {
    let home = || {
        std::env::var_os("HOME")
            .filter(|value| !value.is_empty())
            .or_else(|| std::env::var_os("USERPROFILE").filter(|value| !value.is_empty()))
    };
    if path == "~" {
        if let Some(home) = home() {
            return PathBuf::from(home);
        }
    } else if let Some(rest) = path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
        if let Some(home) = home() {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(path)
}

/// `Path(path).parent` with pathlib semantics (`""` and `"data"` -> `"."`, `"/"` -> `"/"`).
pub fn lexical_parent(path: &Path) -> PathBuf {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        Some(_) => PathBuf::from("."),
        None => {
            if path.has_root() {
                path.to_path_buf()
            } else {
                PathBuf::from(".")
            }
        }
    }
}

/// `Path.resolve(strict=False)`: absolute, symlinks of the existing prefix resolved, `..` collapsed.
pub fn resolve_path(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    if let Ok(canonical) = absolute.canonicalize() {
        return canonical;
    }
    // Resolve the longest existing ancestor and append the rest lexically.
    let mut existing = absolute.clone();
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(canonical) = existing.canonicalize() {
            let mut result = canonical;
            for part in rest.iter().rev() {
                if part == ".." {
                    result.pop();
                } else if part != "." {
                    result.push(part);
                }
            }
            return result;
        }
        match (existing.file_name().map(|name| name.to_os_string()), existing.parent()) {
            (Some(name), Some(parent)) => {
                rest.push(name);
                existing = parent.to_path_buf();
            }
            _ => break,
        }
    }
    normalize_lexically(&absolute)
}

fn normalize_lexically(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                result.pop();
            }
            Component::CurDir => {}
            other => result.push(other.as_os_str()),
        }
    }
    result
}

pub fn resolve_effective_settings(
    persisted: &PersistedSettings,
    environ: &HashMap<String, String>,
    runtime_mode: &str,
    policy_values: Option<&Map<String, Value>>,
) -> EffectiveSettingsSnapshot {
    let empty = Map::new();
    let policy = policy_values.unwrap_or(&empty);
    let platform = match policy.get("platform") {
        Some(value) if truthy(value) => display_str(value),
        _ => match environment_value(["BENTO_PLATFORM"], environ) {
            Some(value) if !value.is_empty() => value,
            _ => "auto".to_string(),
        },
    };
    let mut order: Vec<String> = Vec::new();
    let mut values: HashMap<String, EffectiveSetting> = HashMap::new();
    for definition in SETTINGS_REGISTRY.iter() {
        let key: &str = definition.key.as_ref();
        let default = platform_default(key, &platform).clone();
        let environment_value = environment_value(definition.env_aliases.iter(), environ);
        let saved = persisted.values.get(key);
        let secret_reference = persisted.secret_references.get(key);

        let (raw, mut source, mut locked) = if let Some(value) = policy.get(key) {
            (value.clone(), SettingSource::Policy, true)
        } else if runtime_mode == "headless" && environment_value.is_some() {
            (
                Value::String(environment_value.clone().unwrap_or_default()),
                SettingSource::Environment,
                true,
            )
        } else if let (Some(saved), false) = (saved, definition.secret) {
            (deserialize(saved), SettingSource::Saved, false)
        } else {
            (default.clone(), SettingSource::Default, !definition.editable)
        };

        if definition.secret {
            let environment_configured = environment_value
                .as_deref()
                .is_some_and(|value| !value.trim().is_empty());
            let reference_configured = secret_reference.is_some_and(|reference| reference.configured);
            let configured = environment_configured || reference_configured;
            if environment_configured {
                source = SettingSource::Environment;
                locked = runtime_mode == "headless";
            } else if reference_configured {
                source = SettingSource::Saved;
                locked = false;
            }
            order.push(key.to_string());
            values.insert(
                key.to_string(),
                EffectiveSetting {
                    key: key.to_string(),
                    value: None,
                    source,
                    locked,
                    configured: Some(configured),
                },
            );
            continue;
        }

        let parsed = match coerce(&definition.value_type, &raw) {
            Ok(parsed) => parsed,
            Err(_) => {
                source = SettingSource::Default;
                locked = !definition.editable;
                default
            }
        };
        order.push(key.to_string());
        values.insert(
            key.to_string(),
            EffectiveSetting {
                key: key.to_string(),
                value: some_value(parsed),
                source,
                locked,
                configured: None,
            },
        );
    }
    normalize_smart_search(&mut values, &platform);
    let values = order
        .into_iter()
        .filter_map(|key| values.remove(&key).map(|item| (key, item)))
        .collect();
    EffectiveSettingsSnapshot {
        revision: persisted.revision,
        values,
    }
}

/// Values older builds may still hold (a `.env`, a row the `0009` migration has not rewritten yet).
///
/// `jina` (or any unknown provider) follows the migration rule: `custom` when its model file exists,
/// otherwise `disabled`. An unknown managed model falls back to the recommended one.
fn normalize_smart_search(values: &mut HashMap<String, EffectiveSetting>, platform: &str) {
    let Some(provider) = values.get("embeddings_provider").cloned() else {
        return;
    };
    let provider_value = value_or_null(&provider.value);
    if !value_in_choices(EMBEDDINGS_PROVIDER_CHOICES.iter(), &provider_value) {
        let model = values.get("custom_model_path").cloned();
        let configured_path = model
            .as_ref()
            .map(|item| value_or_null(&item.value))
            .filter(truthy)
            .map(|value| display_str(&value).trim().to_string())
            .unwrap_or_default();
        let candidate_path = if configured_path.is_empty() {
            LEGACY_CUSTOM_MODEL_PATH.to_string()
        } else {
            configured_path.clone()
        };
        let data_dir = values
            .get("data_dir")
            .map(|item| value_or_null(&item.value))
            .filter(truthy)
            .map(|value| display_str(&value))
            .unwrap_or_default();
        let exists = resolve_model_path(&candidate_path, &data_dir).is_file();
        let previous = if truthy(&provider_value) {
            display_str(&provider_value)
        } else {
            String::new()
        };
        let migrated = migrate_embeddings_provider(&previous, exists).to_string();
        values.insert(
            "embeddings_provider".to_string(),
            EffectiveSetting {
                value: Some(Value::String(migrated)),
                ..provider.clone()
            },
        );
        if exists && configured_path.is_empty() {
            if let Some(model) = model {
                values.insert(
                    "custom_model_path".to_string(),
                    EffectiveSetting {
                        value: Some(Value::String(candidate_path)),
                        ..model
                    },
                );
            }
        }
    }
    if let Some(current) = values.get("embeddings_provider").cloned() {
        if !value_in_choices(embeddings_provider_choices(platform), &value_or_null(&current.value)) {
            values.insert(
                "embeddings_provider".to_string(),
                EffectiveSetting {
                    value: Some(Value::String("disabled".to_string())),
                    ..current
                },
            );
        }
    }
    if let Some(model_choice) = values.get("smart_search_model").cloned() {
        if !value_in_choices(
            definition("smart_search_model").choices.iter(),
            &value_or_null(&model_choice.value),
        ) {
            let fallback = platform_default("smart_search_model", platform).clone();
            values.insert(
                "smart_search_model".to_string(),
                EffectiveSetting {
                    value: some_value(fallback),
                    ..model_choice
                },
            );
        }
    }
}

/// A model or binary path as the runtime reads it: relative paths are relative to `data_dir`'s parent.
pub fn resolve_model_path(path: &str, data_dir: &str) -> PathBuf {
    let candidate = expand_user(path);
    if candidate.is_absolute() {
        return candidate;
    }
    resolve_path(&lexical_parent(Path::new(data_dir)).join(candidate))
}

pub struct GetSettingsUseCase {
    settings: Arc<dyn SettingsRepositoryPort>,
}

impl GetSettingsUseCase {
    pub fn new(settings: Arc<dyn SettingsRepositoryPort>) -> Self {
        Self { settings }
    }

    pub async fn execute(&self) -> Result<PublicSettings, DomainError> {
        self.settings.get_public_settings().await
    }
}

/// Keyword arguments of `EditableSettingsService` that have defaults.
#[derive(Clone)]
pub struct EditableSettingsServiceOptions {
    /// `None`: a copy of the process environment.
    pub environ: Option<HashMap<String, String>>,
    /// Default: `"headless"`.
    pub runtime_mode: String,
    pub policy_values: Map<String, Value>,
    /// Lowest-precedence saved values (serialized under any persisted row of the same key).
    pub bootstrap_values: Map<String, Value>,
    pub model_catalog: Option<Arc<dyn ModelCatalogPort>>,
}

impl Default for EditableSettingsServiceOptions {
    fn default() -> Self {
        Self {
            environ: None,
            runtime_mode: "headless".to_string(),
            policy_values: Map::new(),
            bootstrap_values: Map::new(),
            model_catalog: None,
        }
    }
}

pub struct EditableSettingsService {
    repository: Arc<dyn SettingsRepositoryPort>,
    model_catalog: Option<Arc<dyn ModelCatalogPort>>,
    environ: HashMap<String, String>,
    runtime_mode: String,
    policy_values: Map<String, Value>,
    bootstrap_values: Map<String, Value>,
}

impl EditableSettingsService {
    pub fn new(repository: Arc<dyn SettingsRepositoryPort>, options: EditableSettingsServiceOptions) -> Self {
        Self {
            repository,
            model_catalog: options.model_catalog,
            environ: options.environ.unwrap_or_else(|| std::env::vars().collect()),
            runtime_mode: options.runtime_mode,
            policy_values: options.policy_values,
            bootstrap_values: options.bootstrap_values,
        }
    }

    pub async fn snapshot(&self) -> Result<EffectiveSettingsSnapshot, DomainError> {
        let mut persisted = self.repository.load().await?;
        if !self.bootstrap_values.is_empty() {
            let mut values = persisted.values.clone();
            for (key, value) in &self.bootstrap_values {
                values.entry(key.clone()).or_insert_with(|| serialize(value));
            }
            persisted = PersistedSettings {
                revision: persisted.revision,
                values,
                secret_references: persisted.secret_references.clone(),
            };
        }
        Ok(resolve_effective_settings(
            &persisted,
            &self.environ,
            &self.runtime_mode,
            Some(&self.policy_values),
        ))
    }

    pub async fn validate(
        &self,
        values: &Map<String, Value>,
        secret_references: Option<&HashMap<String, SecretReferenceMutation>>,
        run_probes: bool,
    ) -> Result<SettingsValidationResult, DomainError> {
        let snapshot = self.snapshot().await?;
        let empty = HashMap::new();
        let references = secret_references.unwrap_or(&empty);
        let mut errors: Vec<FieldIssue> = Vec::new();
        let mut warnings: Vec<FieldIssue> = Vec::new();
        let mut normalized: HashMap<String, Value> = HashMap::new();
        for (key, raw) in values {
            let Some(definition) = SETTINGS_BY_KEY.get(key.as_str()) else {
                errors.push(issue(key, "unknown_setting", "Unknown setting"));
                continue;
            };
            if definition.secret {
                errors.push(issue(
                    key,
                    "secret_plaintext_forbidden",
                    "Secret values are not accepted by this API",
                ));
                continue;
            }
            let locked = snapshot.values.get(key.as_str()).is_some_and(|item| item.locked);
            if locked || !definition.editable {
                errors.push(issue(
                    key,
                    "settings_source_locked",
                    "Setting is controlled by its source",
                ));
                continue;
            }
            match coerce(&definition.value_type, raw).and_then(|value| {
                validate_constraints(definition, &value)?;
                Ok(value)
            }) {
                Ok(value) => {
                    normalized.insert(key.clone(), value);
                }
                Err(error) => errors.push(issue(key, "invalid_value", &error.0)),
            }
        }

        for (key, mutation) in references {
            let definition = SETTINGS_BY_KEY.get(key.as_str());
            let Some(definition) = definition.filter(|definition| definition.secret) else {
                errors.push(issue(key, "invalid_secret_reference", "Setting is not a secret field"));
                continue;
            };
            let locked = snapshot.values.get(key.as_str()).is_some_and(|item| item.locked);
            if locked || !definition.editable {
                errors.push(issue(
                    key,
                    "settings_source_locked",
                    "Secret is controlled by its source",
                ));
                continue;
            }
            if mutation.configured && !valid_secret_reference(mutation.reference.as_deref()) {
                errors.push(issue(
                    key,
                    "invalid_secret_reference",
                    "Configured secrets require an opaque reference",
                ));
            }
            if !mutation.configured && mutation.reference.is_some() {
                errors.push(issue(
                    key,
                    "invalid_secret_reference",
                    "Missing secrets cannot retain a reference",
                ));
            }
        }

        let mut candidate: HashMap<String, Value> = snapshot
            .values
            .iter()
            .filter(|(_, item)| item.configured.is_none())
            .map(|(key, item)| (key.to_string(), value_or_null(&item.value)))
            .collect();
        candidate.extend(normalized.iter().map(|(key, value)| (key.clone(), value.clone())));
        let mut configured: HashMap<String, bool> = snapshot
            .values
            .iter()
            .filter_map(|(key, item)| item.configured.map(|flag| (key.to_string(), flag)))
            .collect();
        configured.extend(
            references
                .iter()
                .map(|(key, mutation)| (key.clone(), mutation.configured)),
        );
        errors.extend(cross_validate(&candidate, &configured, self.model_catalog.as_deref()));
        warnings.extend(cross_warnings(&candidate, &configured));
        let probes = if run_probes && errors.is_empty() {
            run_probes_for(&normalized, &candidate)
        } else {
            Vec::new()
        };
        errors.extend(probes.iter().filter(|probe| probe.status == "failed").map(|probe| {
            issue(
                &probe.key,
                "settings_probe_failed",
                probe.message.as_deref().unwrap_or("Probe failed"),
            )
        }));
        let restart_plan = restart_plan(&snapshot, &normalized, references);
        Ok(SettingsValidationResult {
            valid: errors.is_empty(),
            errors,
            warnings,
            probes,
            restart_plan,
        })
    }

    pub async fn apply(
        &self,
        expected_revision: i64,
        values: &Map<String, Value>,
        secret_references: Option<&HashMap<String, SecretReferenceMutation>>,
    ) -> Result<(EffectiveSettingsSnapshot, RestartPlan), DomainError> {
        let references: HashMap<String, SecretReferenceMutation> = secret_references.cloned().unwrap_or_default();
        let result = self.validate(values, Some(&references), false).await?;
        if !result.valid {
            let locked: Vec<String> = result
                .errors
                .iter()
                .filter(|issue| issue.code == "settings_source_locked")
                .map(|issue| issue.key.clone())
                .collect();
            if !locked.is_empty() {
                return Err(DomainError::settings_source_locked(locked));
            }
            let fields: Vec<Value> = result
                .errors
                .iter()
                .map(|issue| serde_json::json!({"key": issue.key, "code": issue.code, "message": issue.message}))
                .collect();
            let mut details = Map::new();
            details.insert("fields".to_string(), Value::Array(fields));
            return Err(DomainError::validation_failed("Settings validation failed", details));
        }
        let mut serialized: HashMap<String, String> = HashMap::new();
        for (key, value) in values {
            let coerced = coerce(&definition(key).value_type, value)
                .map_err(|error| DomainError::validation_failed(error.0, None))?;
            serialized.insert(key.clone(), serialize(&coerced));
        }
        self.repository
            .compare_and_set(expected_revision, &serialized, &references)
            .await?;
        Ok((self.snapshot().await?, result.restart_plan))
    }

    pub async fn import_preview(&self, content: &str) -> Result<Map<String, Value>, DomainError> {
        let snapshot = self.snapshot().await?;
        let mut items: Vec<Value> = Vec::new();
        let mut unknown: Vec<String> = Vec::new();
        for (alias, raw) in parse_dotenv(content) {
            let Some(definition) = SETTINGS_BY_ALIAS.get(alias.as_str()) else {
                unknown.push(alias);
                continue;
            };
            let key: &str = definition.key.as_ref();
            let locked = snapshot.values.get(key).is_some_and(|item| item.locked);
            let mut item = Map::new();
            item.insert("env_key".to_string(), Value::String(alias.clone()));
            item.insert("key".to_string(), Value::String(key.to_string()));
            item.insert("secret".to_string(), Value::Bool(definition.secret));
            item.insert("locked".to_string(), Value::Bool(locked));
            item.insert(
                "status".to_string(),
                Value::String(if locked { "locked" } else { "ready" }.to_string()),
            );
            if definition.secret {
                item.insert("configured".to_string(), Value::Bool(!raw.trim().is_empty()));
            } else {
                match coerce(&definition.value_type, &Value::String(raw)) {
                    Ok(value) => {
                        item.insert("value".to_string(), value);
                    }
                    Err(_) => {
                        item.insert("status".to_string(), Value::String("invalid".to_string()));
                    }
                }
            }
            items.push(Value::Object(item));
        }
        unknown.sort();
        unknown.dedup();
        let mut result = Map::new();
        result.insert("revision".to_string(), Value::from(snapshot.revision));
        result.insert("items".to_string(), Value::Array(items));
        result.insert(
            "unknown_keys".to_string(),
            Value::Array(unknown.into_iter().map(Value::String).collect()),
        );
        Ok(result)
    }

    pub async fn export(&self) -> Result<Map<String, Value>, DomainError> {
        let snapshot = self.snapshot().await?;
        let mut exported = Map::new();
        for definition in SETTINGS_REGISTRY.iter() {
            if definition.secret || !definition.editable {
                continue;
            }
            let key: &str = definition.key.as_ref();
            if let Some(item) = snapshot.values.get(key) {
                exported.insert(key.to_string(), value_or_null(&item.value));
            }
        }
        let mut result = Map::new();
        result.insert("format".to_string(), Value::String("bento-settings".to_string()));
        result.insert("version".to_string(), Value::from(1));
        result.insert("revision".to_string(), Value::from(snapshot.revision));
        result.insert("values".to_string(), Value::Object(exported));
        Ok(result)
    }
}

fn issue(key: &str, code: &str, message: &str) -> FieldIssue {
    FieldIssue {
        key: key.to_string(),
        code: code.to_string(),
        message: message.to_string(),
    }
}

/// The first alias present in `environ` (exact case).
fn environment_value<I, S>(aliases: I, environ: &HashMap<String, String>) -> Option<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    aliases
        .into_iter()
        .find_map(|alias| environ.get(alias.as_ref()).cloned())
}

/// A failed coercion or constraint ; the text is the message shown to the user.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct CoerceError(pub String);

fn quoted_repr(text: &str) -> String {
    if text.contains('\'') && !text.contains('"') {
        format!("\"{text}\"")
    } else {
        format!("'{}'", text.replace('\'', "\\'"))
    }
}

fn json_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(number) if number.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// Integer literal: surrounding whitespace, a sign, and `_` between digits.
fn parse_int_text(text: &str) -> Option<i64> {
    let trimmed = text.trim();
    let (negative, digits) = match trimmed.as_bytes().first() {
        Some(b'-') => (true, &trimmed[1..]),
        Some(b'+') => (false, &trimmed[1..]),
        _ => (false, trimmed),
    };
    if digits.is_empty() || digits.starts_with('_') || digits.ends_with('_') || digits.contains("__") {
        return None;
    }
    let cleaned: String = digits.chars().filter(|character| *character != '_').collect();
    if !cleaned.chars().all(|character| character.is_ascii_digit()) {
        return None;
    }
    let value: i64 = cleaned.parse().ok()?;
    Some(if negative { -value } else { value })
}

/// Float literal (surrounding whitespace, `_` between digits, `inf`/`nan`).
fn parse_float_text(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.starts_with('_') || trimmed.ends_with('_') || trimmed.contains("__") {
        return None;
    }
    let cleaned: String = trimmed.chars().filter(|character| *character != '_').collect();
    let lowered = cleaned.to_ascii_lowercase();
    let unsigned = lowered.trim_start_matches(['+', '-']);
    if matches!(unsigned, "inf" | "infinity" | "nan") {
        return lowered.parse().ok();
    }
    if !cleaned
        .chars()
        .all(|character| character.is_ascii_digit() || matches!(character, '.' | 'e' | 'E' | '+' | '-'))
    {
        return None;
    }
    cleaned.parse().ok()
}

fn float_value(value: f64) -> Value {
    serde_json::Number::from_f64(value)
        .map(Value::Number)
        .unwrap_or(Value::Null)
}

/// `_coerce`: `None` (JSON null) stays null; integers and numbers parse as integer/float literals; booleans
/// accept `1/true/yes/on` and `0/false/no/off`; every other type is `str(raw).strip()`.
pub fn coerce(value_type: &SettingValueType, raw: &Value) -> Result<Value, CoerceError> {
    if raw.is_null() {
        return Ok(Value::Null);
    }
    match value_type {
        SettingValueType::Integer => match raw {
            Value::Bool(_) => Err(CoerceError("Expected an integer".to_string())),
            Value::Number(number) => {
                if let Some(value) = number.as_i64() {
                    Ok(Value::from(value))
                } else if let Some(value) = number.as_u64() {
                    i64::try_from(value)
                        .map(Value::from)
                        .map_err(|_| CoerceError("integer too large to convert".to_string()))
                } else {
                    let value = number.as_f64().unwrap_or(f64::NAN);
                    if value.is_nan() {
                        Err(CoerceError("cannot convert float NaN to integer".to_string()))
                    } else if value.is_infinite() {
                        Err(CoerceError("cannot convert float infinity to integer".to_string()))
                    } else {
                        // `int(2.7) == 2`; values beyond i64 saturate.
                        Ok(Value::from(value.trunc() as i64))
                    }
                }
            }
            Value::String(text) => parse_int_text(text)
                .map(Value::from)
                .ok_or_else(|| CoerceError(format!("invalid literal for int() with base 10: {}", quoted_repr(text)))),
            other => Err(CoerceError(format!(
                "int() argument must be a string, a bytes-like object or a real number, not '{}'",
                json_type_name(other)
            ))),
        },
        SettingValueType::Number => match raw {
            Value::Bool(_) => Err(CoerceError("Expected a number".to_string())),
            Value::Number(number) => Ok(float_value(number.as_f64().unwrap_or(0.0))),
            Value::String(text) => parse_float_text(text)
                .map(float_value)
                .ok_or_else(|| CoerceError(format!("could not convert string to float: {}", quoted_repr(text)))),
            other => Err(CoerceError(format!(
                "float() argument must be a string or a real number, not '{}'",
                json_type_name(other)
            ))),
        },
        SettingValueType::Boolean => {
            if let Value::Bool(flag) = raw {
                return Ok(Value::Bool(*flag));
            }
            let normalized = display_str(raw).trim().to_lowercase();
            match normalized.as_str() {
                "1" | "true" | "yes" | "on" => Ok(Value::Bool(true)),
                "0" | "false" | "no" | "off" => Ok(Value::Bool(false)),
                _ => Err(CoerceError("Expected a boolean".to_string())),
            }
        }
        _ => Ok(Value::String(display_str(raw).trim().to_string())),
    }
}

fn validate_constraints(definition: &SettingDefinition, value: &Value) -> Result<(), CoerceError> {
    if !definition.choices.is_empty() && !value_in_choices(definition.choices.iter(), value) {
        let choices: Vec<String> = definition
            .choices
            .iter()
            .map(|choice| AsRef::<str>::as_ref(choice).to_string())
            .collect();
        return Err(CoerceError(format!("Expected one of: {}", choices.join(", "))));
    }
    if let Some(minimum) = definition.minimum {
        let Some(number) = value.as_f64() else {
            return Err(CoerceError(format!(
                "'<' not supported between instances of '{}' and 'float'",
                json_type_name(value)
            )));
        };
        if number < minimum {
            return Err(CoerceError(format!("Must be at least {}", format_g(minimum))));
        }
    }
    if let Some(maximum) = definition.maximum {
        let Some(number) = value.as_f64() else {
            return Err(CoerceError(format!(
                "'>' not supported between instances of '{}' and 'float'",
                json_type_name(value)
            )));
        };
        if number > maximum {
            return Err(CoerceError(format!("Must be at most {}", format_g(maximum))));
        }
    }
    Ok(())
}

/// Telegram mode without build credentials stays valid: the library keeps working locally.
fn cross_warnings(values: &HashMap<String, Value>, configured: &HashMap<String, bool>) -> Vec<FieldIssue> {
    let mut warnings = Vec::new();
    let telegram = values.get("storage_backend").and_then(Value::as_str) == Some("telegram");
    let credentials = ["telegram_api_id", "telegram_api_hash"]
        .iter()
        .all(|key| configured.get(*key).copied().unwrap_or(false));
    if telegram && !credentials {
        warnings.push(issue(
            "storage_backend",
            "telegram_not_available",
            "This build has no Telegram application credentials",
        ));
    }
    let server_url = values
        .get("embedding_server_url")
        .filter(|value| truthy(value))
        .map(display_str);
    let server_url = server_url.unwrap_or_default().trim().to_string();
    if !server_url.is_empty()
        && matches!(url_scheme(&server_url).as_str(), "http" | "https")
        && !is_loopback_url(&server_url)
    {
        // File text is sent to this server to be embedded; outside this device it leaves unencrypted.
        warnings.push(issue(
            "embedding_server_url",
            "embedding_server_not_local",
            "The embedding server is not on this device",
        ));
    }
    warnings
}

/// `urllib.parse.urlparse(url).scheme`: lowercase, empty when the prefix is not a valid scheme.
pub(crate) fn url_scheme(url: &str) -> String {
    let Some(index) = url.find(':') else {
        return String::new();
    };
    let candidate = &url[..index];
    let mut characters = candidate.chars();
    match characters.next() {
        Some(first) if first.is_ascii_alphabetic() => {}
        _ => return String::new(),
    }
    if candidate
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, '+' | '-' | '.'))
    {
        candidate.to_ascii_lowercase()
    } else {
        String::new()
    }
}

/// `urlparse(url).hostname`: lowercase, IPv6 brackets removed; `None` without a network location.
pub(crate) fn url_hostname(url: &str) -> Option<String> {
    let scheme = url_scheme(url);
    let rest = if scheme.is_empty() {
        url
    } else {
        &url[scheme.len() + 1..]
    };
    let rest = rest.strip_prefix("//")?;
    let netloc_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let netloc = &rest[..netloc_end];
    let host_port = netloc.rsplit_once('@').map_or(netloc, |(_, host)| host);
    let host = if let Some(stripped) = host_port.strip_prefix('[') {
        stripped.split_once(']').map_or(stripped, |(host, _)| host)
    } else {
        host_port.split_once(':').map_or(host_port, |(host, _)| host)
    };
    if host.is_empty() {
        None
    } else {
        Some(host.to_lowercase())
    }
}

fn is_loopback_url(url: &str) -> bool {
    let host = url_hostname(url).unwrap_or_default();
    if host == "localhost" {
        return true;
    }
    host.parse::<std::net::IpAddr>()
        .is_ok_and(|address| address.is_loopback())
}

/// Whether the path is a filesystem root (or empty, which pathlib reads as `.`).
fn is_filesystem_root(path: &str) -> bool {
    Path::new(path)
        .components()
        .all(|component| matches!(component, Component::Prefix(_) | Component::RootDir | Component::CurDir))
}

fn cross_validate(
    values: &HashMap<String, Value>,
    configured: &HashMap<String, bool>,
    model_catalog: Option<&dyn ModelCatalogPort>,
) -> Vec<FieldIssue> {
    let _ = configured;
    let mut issues = Vec::new();
    if values.get("storage_backend").and_then(Value::as_str) == Some("fake")
        && values.get("environment").and_then(Value::as_str) == Some("production")
    {
        issues.push(issue(
            "storage_backend",
            "storage_backend_unavailable",
            "The simulated Telegram is not available",
        ));
    }
    let data_dir = str_or(values, "data_dir", "");
    if is_filesystem_root(&data_dir) {
        issues.push(issue(
            "data_dir",
            "filesystem_root_forbidden",
            "The data directory cannot be a filesystem root",
        ));
    }
    let server_url = str_or(values, "embedding_server_url", "").trim().to_string();
    if !server_url.is_empty() && !matches!(url_scheme(&server_url).as_str(), "http" | "https") {
        issues.push(issue(
            "embedding_server_url",
            "invalid_url",
            "Expected an HTTP or HTTPS URL",
        ));
    }
    issues.extend(smart_search_issues(values, &server_url, model_catalog));
    issues
}

fn smart_search_issues(
    values: &HashMap<String, Value>,
    server_url: &str,
    model_catalog: Option<&dyn ModelCatalogPort>,
) -> Vec<FieldIssue> {
    let provider = values.get("embeddings_provider").filter(|value| !value.is_null());
    let platform = str_or(values, "platform", "auto");
    if let Some(provider) = provider {
        if !value_in_choices(embeddings_provider_choices(&platform), provider) {
            return vec![issue(
                "embeddings_provider",
                "smart_search_unavailable",
                "Search by meaning is not available on this device",
            )];
        }
    }
    let provider = provider.and_then(Value::as_str);
    if provider == Some("custom") && server_url.is_empty() && str_or(values, "custom_model_path", "").trim().is_empty()
    {
        // An external server (`embedding_server_url`) brings its own model.
        return vec![issue(
            "custom_model_path",
            "model_path_required",
            "A model path is required",
        )];
    }
    if provider != Some("managed") {
        return Vec::new();
    }
    let model_id = str_or(values, "smart_search_model", "");
    let dims = values.get("embedding_dimensions").filter(|value| !value.is_null());
    let spec = model_catalog.and_then(|catalog| catalog.get(&model_id, None));
    if let Some(spec) = spec {
        let requested = match dims {
            Some(value) => match coerce(&SettingValueType::Integer, value) {
                Ok(Value::Number(number)) => number.as_i64().unwrap_or_default(),
                _ => return vec![issue("embedding_dimensions", "invalid_value", "Expected an integer")],
            },
            None => i64::from(spec.default_dims),
        };
        if let Err(error) = spec.validate_dims(requested) {
            let allowed = error
                .details
                .get("allowed")
                .cloned()
                .unwrap_or(Value::Array(Vec::new()));
            return vec![issue("embedding_dimensions", &error.code, &dims_message(&allowed))];
        }
        return Vec::new();
    }
    let allowed = MANAGED_MODEL_DIMS.get(model_id.as_str());
    let Some(allowed) = allowed.filter(|_| model_catalog.is_none()) else {
        return vec![issue(
            "smart_search_model",
            "invalid_model_spec",
            "Unknown smart search model",
        )];
    };
    let allowed: Vec<i64> = allowed.iter().map(|dim| i64::from(*dim)).collect();
    if let Some(dims) = dims {
        let matches = dims
            .as_f64()
            .is_some_and(|value| allowed.iter().any(|dim| *dim as f64 == value));
        if !matches {
            let allowed = Value::Array(allowed.iter().map(|dim| Value::from(*dim)).collect());
            return vec![issue(
                "embedding_dimensions",
                "invalid_model_spec",
                &dims_message(&allowed),
            )];
        }
    }
    Vec::new()
}

fn dims_message(allowed: &Value) -> String {
    let values: Vec<String> = match allowed {
        Value::Array(items) => items.iter().map(display_str).collect(),
        Value::Null => Vec::new(),
        other => vec![display_str(other)],
    };
    format!("Expected one of: {}", values.join(", "))
}

/// Whether `path` is writable, checked by creating (and removing) a probe file in it.
fn directory_writable(path: &Path) -> bool {
    if !path.is_dir() {
        return false;
    }
    let probe = path.join(format!(".bento-probe-{}", uuid::Uuid::new_v4().simple()));
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&probe) {
        Ok(file) => {
            drop(file);
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// `os.access(path, os.X_OK)` for a regular file.
fn executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).is_ok_and(|metadata| metadata.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

fn probe(key: &str, passed: bool, failure: &str) -> ProbeResult {
    ProbeResult {
        key: key.to_string(),
        status: if passed { "passed" } else { "failed" }.to_string(),
        message: if passed { None } else { Some(failure.to_string()) },
    }
}

/// `_run_probes`.
fn run_probes_for(changed: &HashMap<String, Value>, candidate: &HashMap<String, Value>) -> Vec<ProbeResult> {
    let mut results = Vec::new();
    if changed.contains_key("data_dir") {
        let path = expand_user(&candidate.get("data_dir").map(display_str).unwrap_or_default());
        let parent = if path.exists() {
            path.clone()
        } else {
            lexical_parent(&path)
        };
        let passed = parent.exists() && directory_writable(&parent);
        results.push(probe("data_dir", passed, "Directory is not writable"));
    }
    let data_dir = str_or(candidate, "data_dir", "");
    if candidate.get("embeddings_provider").and_then(Value::as_str) == Some("custom") {
        for key in ["custom_model_path", "custom_mmproj_path"] {
            let configured_path = str_or(candidate, key, "").trim().to_string();
            if !changed.contains_key(key) || configured_path.is_empty() {
                continue;
            }
            let passed = resolve_model_path(&configured_path, &data_dir).is_file();
            results.push(probe(key, passed, "Model file was not found"));
        }
    }
    let server_path = str_or(candidate, "llama_server_path", "").trim().to_string();
    if changed.contains_key("llama_server_path") && !server_path.is_empty() {
        let path = resolve_model_path(&server_path, &data_dir);
        let passed = path.is_file() && executable(&path);
        results.push(probe(
            "llama_server_path",
            passed,
            "The llama-server program was not found",
        ));
    }
    results
}

fn restart_plan(
    snapshot: &EffectiveSettingsSnapshot,
    values: &HashMap<String, Value>,
    references: &HashMap<String, SecretReferenceMutation>,
) -> RestartPlan {
    let mut changed: Vec<String> = values
        .iter()
        .filter(|(key, value)| {
            let Some(item) = snapshot.values.get(key.as_str()) else {
                return false;
            };
            let coerced = coerce(&definition(key).value_type, value).unwrap_or_else(|_| (*value).clone());
            value_or_null(&item.value) != coerced
        })
        .map(|(key, _)| key.clone())
        .collect();
    // Supplying a secret mutation also covers rotation, where presence remains true.
    changed.extend(
        references
            .keys()
            .filter(|key| snapshot.values.get(key.as_str()).is_some())
            .cloned(),
    );
    let changed: Vec<String> = changed.into_iter().collect::<HashSet<_>>().into_iter().collect();
    let mut changed = changed;
    changed.sort();
    let mut mode = SettingApplyMode::Live;
    for key in &changed {
        let candidate = definition(key).apply_mode.clone();
        if apply_rank(&candidate) > apply_rank(&mode) {
            mode = candidate;
        }
    }
    let services: Vec<String> = match mode {
        SettingApplyMode::Live => vec![],
        SettingApplyMode::RestartWorker => vec!["worker"],
        SettingApplyMode::RestartServices => vec!["api", "worker"],
        SettingApplyMode::RestartApp => vec!["desktop", "api", "worker"],
    }
    .into_iter()
    .map(str::to_string)
    .collect();
    RestartPlan {
        mode,
        affected_keys: changed,
        services,
    }
}

fn valid_secret_reference(reference: Option<&str>) -> bool {
    let Some(reference) = reference else {
        return false;
    };
    let length = reference.chars().count();
    if !(8..=256).contains(&length) {
        return false;
    }
    if !(reference.starts_with("secure:") || reference.starts_with("desktop-secret:")) {
        return false;
    }
    reference
        .chars()
        .all(|character| character.is_alphanumeric() || "-_:/.".contains(character))
}

/// Line boundaries of `str.splitlines`.
fn split_lines(content: &str) -> impl Iterator<Item = &str> {
    content.split([
        '\n', '\r', '\u{0b}', '\u{0c}', '\u{1c}', '\u{1d}', '\u{1e}', '\u{85}', '\u{2028}', '\u{2029}',
    ])
}

/// `KEY=value` lines of a `.env` text (comments, blank lines and lines without `=` skipped; `export ` and one
/// pair of matching quotes removed), in file order.
pub fn parse_dotenv(content: &str) -> Vec<(String, String)> {
    let mut result = Vec::new();
    for line in split_lines(content) {
        let mut stripped = line.trim();
        if stripped.is_empty() || stripped.starts_with('#') || !stripped.contains('=') {
            continue;
        }
        if let Some(rest) = stripped.strip_prefix("export ") {
            stripped = rest.trim_start();
        }
        let Some((key, raw)) = stripped.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let mut raw = raw.trim();
        let bytes = raw.as_bytes();
        if bytes.len() >= 2 && bytes[0] == bytes[bytes.len() - 1] && matches!(bytes[0], b'"' | b'\'') {
            raw = &raw[1..raw.len() - 1];
        }
        if !key.is_empty() {
            result.push((key.to_string(), raw.to_string()));
        }
    }
    result
}

/// `json.dumps(value, separators=(",", ":"), ensure_ascii=False)`.
pub fn serialize(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_string())
}

/// `json.loads(value)`, or the text itself when it is not JSON.
pub fn deserialize(value: &str) -> Value {
    serde_json::from_str(value).unwrap_or_else(|_| Value::String(value.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use parking_lot::Mutex;
    use serde_json::json;

    struct MemorySettingsRepository {
        persisted: Mutex<PersistedSettings>,
    }

    impl MemorySettingsRepository {
        fn new(persisted: PersistedSettings) -> Arc<Self> {
            Arc::new(Self {
                persisted: Mutex::new(persisted),
            })
        }
    }

    #[async_trait]
    impl SettingsRepositoryPort for MemorySettingsRepository {
        async fn load(&self) -> Result<PersistedSettings, DomainError> {
            Ok(self.persisted.lock().clone())
        }

        async fn compare_and_set(
            &self,
            expected_revision: i64,
            values: &HashMap<String, String>,
            secret_references: &HashMap<String, SecretReferenceMutation>,
        ) -> Result<PersistedSettings, DomainError> {
            let mut persisted = self.persisted.lock();
            assert_eq!(expected_revision, persisted.revision);
            let mut merged = persisted.values.clone();
            merged.extend(values.iter().map(|(key, value)| (key.clone(), value.clone())));
            let mut references = persisted.secret_references.clone();
            references.extend(
                secret_references
                    .iter()
                    .map(|(key, value)| (key.clone(), value.clone())),
            );
            *persisted = PersistedSettings {
                revision: expected_revision + 1,
                values: merged,
                secret_references: references,
            };
            Ok(persisted.clone())
        }

        async fn get_public_settings(&self) -> Result<PublicSettings, DomainError> {
            Err(DomainError::simple("not_supported", "Not used by these tests"))
        }

        async fn set_value(&self, key: &str, value: &str) -> Result<(), DomainError> {
            self.persisted.lock().values.insert(key.to_string(), value.to_string());
            Ok(())
        }
    }

    fn persisted(values: &[(&str, Value)]) -> PersistedSettings {
        PersistedSettings {
            revision: 0,
            values: values
                .iter()
                .map(|(key, value)| (key.to_string(), serialize(value)))
                .collect(),
            secret_references: Default::default(),
        }
    }

    fn environ(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    fn map(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    fn service(repository: Arc<MemorySettingsRepository>, runtime_mode: &str) -> EditableSettingsService {
        EditableSettingsService::new(
            repository,
            EditableSettingsServiceOptions {
                environ: Some(HashMap::new()),
                runtime_mode: runtime_mode.to_string(),
                ..Default::default()
            },
        )
    }

    #[test]
    fn registry_aliases_are_unique_and_present() {
        let mut aliases: Vec<String> = Vec::new();
        for definition in SETTINGS_REGISTRY.iter() {
            assert!(
                !definition.env_aliases.is_empty(),
                "{} has no alias",
                AsRef::<str>::as_ref(&definition.key)
            );
            aliases.extend(
                definition
                    .env_aliases
                    .iter()
                    .map(|alias| AsRef::<str>::as_ref(alias).to_string()),
            );
        }
        let unique: HashSet<&String> = aliases.iter().collect();
        assert_eq!(unique.len(), aliases.len());
    }

    #[test]
    fn headless_environment_precedes_saved_values_and_is_locked() {
        let saved = persisted(&[("worker_concurrency", json!(2))]);
        let env = environ(&[("WORKER_CONCURRENCY", "3")]);
        let headless = resolve_effective_settings(&saved, &env, "headless", None);
        let desktop = resolve_effective_settings(&saved, &env, "desktop", None);

        let item = headless.values.get("worker_concurrency").unwrap();
        assert_eq!(item.value, Some(json!(3)));
        assert_eq!(item.source, SettingSource::Environment);
        assert!(item.locked);
        let item = desktop.values.get("worker_concurrency").unwrap();
        assert_eq!(item.value, Some(json!(2)));
        assert_eq!(item.source, SettingSource::Saved);
    }

    #[tokio::test]
    async fn validation_restart_plan_import_redaction_and_safe_export() {
        let repository = MemorySettingsRepository::new(PersistedSettings::default());
        let service = service(repository, "desktop");

        let result = service
            .validate(
                &map(json!({"worker_concurrency": 2, "ocr_provider": "rapidocr"})),
                None,
                false,
            )
            .await
            .unwrap();
        assert!(result.valid, "{:?}", result.errors);
        assert_eq!(result.restart_plan.mode, SettingApplyMode::RestartWorker);
        assert_eq!(result.restart_plan.services, vec!["worker".to_string()]);

        let invalid = service
            .validate(&map(json!({"worker_concurrency": 0})), None, false)
            .await
            .unwrap();
        assert!(!invalid.valid);
        assert_eq!(invalid.errors[0].key, "worker_concurrency");
        assert_eq!(invalid.errors[0].message, "Must be at least 1");

        let preview = service
            .import_preview("WORKER_CONCURRENCY=2\nBENTO_TELEGRAM_API_HASH=top-secret-value\nUNKNOWN_THING=yes")
            .await
            .unwrap();
        let items = preview["items"].as_array().unwrap();
        let secret = items.iter().find(|item| item["key"] == "telegram_api_hash").unwrap();
        assert_eq!(
            secret,
            &json!({
                "env_key": "BENTO_TELEGRAM_API_HASH",
                "key": "telegram_api_hash",
                "secret": true,
                // Build credentials are never user input, so importing them is refused.
                "locked": true,
                "status": "locked",
                "configured": true,
            })
        );
        assert!(!format!("{preview:?}").contains("top-secret-value"));
        assert_eq!(preview["unknown_keys"], json!(["UNKNOWN_THING"]));

        service
            .apply(0, &map(json!({"worker_concurrency": 2})), None)
            .await
            .unwrap();
        let exported = service.export().await.unwrap();
        assert_eq!(exported["values"]["worker_concurrency"], json!(2));
        assert!(exported["values"].get("telegram_api_hash").is_none());
    }

    #[tokio::test]
    async fn apply_reports_locked_keys_and_invalid_fields() {
        let repository = MemorySettingsRepository::new(PersistedSettings::default());
        let service = EditableSettingsService::new(
            repository,
            EditableSettingsServiceOptions {
                environ: Some(environ(&[("WORKER_CONCURRENCY", "3")])),
                ..Default::default()
            },
        );
        let locked = service
            .apply(0, &map(json!({"worker_concurrency": 2})), None)
            .await
            .unwrap_err();
        assert_eq!(locked.code, "settings_source_locked");
        assert_eq!(locked.details["keys"], json!(["worker_concurrency"]));

        let invalid = service
            .apply(0, &map(json!({"trash_retention_days": "x"})), None)
            .await
            .unwrap_err();
        assert_eq!(invalid.code, "validation_failed");
        assert_eq!(invalid.details["fields"][0]["code"], json!("invalid_value"));
        assert_eq!(
            invalid.details["fields"][0]["message"],
            json!("invalid literal for int() with base 10: 'x'")
        );
    }

    #[test]
    fn secret_snapshot_exposes_presence_never_plaintext() {
        let mut saved = PersistedSettings::default();
        saved.secret_references.insert(
            "telegram_api_hash".to_string(),
            SecretReferenceMutation {
                reference: Some("secure:telegram-hash".to_string()),
                configured: true,
            },
        );
        let snapshot = resolve_effective_settings(&saved, &HashMap::new(), "desktop", None);
        let secret = snapshot.values.get("telegram_api_hash").unwrap();
        assert_eq!(secret.value, None);
        assert_eq!(secret.configured, Some(true));
        assert!(!format!("{snapshot:?}").contains("secure:telegram-hash"));
    }

    #[test]
    fn fake_storage_backend_is_rejected_in_production() {
        let base = |environment: &str| -> HashMap<String, Value> {
            [
                ("storage_backend".to_string(), json!("fake")),
                ("data_dir".to_string(), json!("/tmp/bento-data")),
                ("environment".to_string(), json!(environment)),
            ]
            .into_iter()
            .collect()
        };
        let issues = cross_validate(&base("production"), &HashMap::new(), None);
        assert_eq!(
            issues.iter().map(|issue| issue.code.as_str()).collect::<Vec<_>>(),
            vec!["storage_backend_unavailable"]
        );
        assert!(cross_validate(&base("local"), &HashMap::new(), None).is_empty());
    }

    #[test]
    fn data_dir_root_and_embedding_server_url_are_checked() {
        let values = |data_dir: &str, url: &str| -> HashMap<String, Value> {
            [
                ("data_dir".to_string(), json!(data_dir)),
                ("embedding_server_url".to_string(), json!(url)),
            ]
            .into_iter()
            .collect()
        };
        let codes = |data_dir: &str, url: &str| -> Vec<String> {
            cross_validate(&values(data_dir, url), &HashMap::new(), None)
                .into_iter()
                .map(|issue| issue.code)
                .collect()
        };
        assert_eq!(codes("/", ""), vec!["filesystem_root_forbidden"]);
        assert_eq!(codes("", ""), vec!["filesystem_root_forbidden"]);
        assert!(codes("/srv/bento", "http://127.0.0.1:8080").is_empty());
        assert_eq!(codes("/srv/bento", "ftp://example"), vec!["invalid_url"]);
        let warnings = cross_warnings(&values("/srv", "https://embed.bento.example/v1"), &HashMap::new());
        assert_eq!(warnings[0].code, "embedding_server_not_local");
        assert!(cross_warnings(&values("/srv", "http://[::1]:9000"), &HashMap::new()).is_empty());
        assert!(cross_warnings(&values("/srv", "http://localhost:9000"), &HashMap::new()).is_empty());
    }

    #[test]
    fn coerce_follows_the_coercion_rules() {
        assert_eq!(coerce(&SettingValueType::Integer, &json!(" 7 ")).unwrap(), json!(7));
        assert_eq!(coerce(&SettingValueType::Integer, &json!(2.9)).unwrap(), json!(2));
        assert!(coerce(&SettingValueType::Integer, &json!(true)).is_err());
        assert_eq!(coerce(&SettingValueType::Number, &json!("2")).unwrap(), json!(2.0));
        assert_eq!(coerce(&SettingValueType::Boolean, &json!("On")).unwrap(), json!(true));
        assert_eq!(coerce(&SettingValueType::Boolean, &json!(0)).unwrap(), json!(false));
        assert!(coerce(&SettingValueType::Boolean, &json!("maybe")).is_err());
        assert_eq!(coerce(&SettingValueType::String, &json!("  x ")).unwrap(), json!("x"));
        assert_eq!(coerce(&SettingValueType::String, &json!(true)).unwrap(), json!("True"));
        assert_eq!(coerce(&SettingValueType::String, &Value::Null).unwrap(), Value::Null);
    }

    #[test]
    fn format_g_matches_general_format() {
        assert_eq!(format_g(1.0), "1");
        assert_eq!(format_g(65535.0), "65535");
        assert_eq!(format_g(1_000_000.0), "1e+06");
        assert_eq!(format_g(0.5), "0.5");
        assert_eq!(format_g(2048.0), "2048");
    }

    #[test]
    fn secret_references_must_be_opaque() {
        assert!(valid_secret_reference(Some("secure:telegram-hash")));
        assert!(valid_secret_reference(Some("desktop-secret:a/b.c")));
        assert!(!valid_secret_reference(Some("secure:")));
        assert!(!valid_secret_reference(Some("plain-value-123")));
        assert!(!valid_secret_reference(Some("secure:with space")));
        assert!(!valid_secret_reference(None));
    }

    #[test]
    fn dotenv_parsing_skips_comments_and_strips_quotes() {
        let parsed = parse_dotenv("# c\nexport A=1\nB = \"two words\"\nC='x'\nnovalue\n=orphan\r\nD=\n");
        assert_eq!(
            parsed,
            vec![
                ("A".to_string(), "1".to_string()),
                ("B".to_string(), "two words".to_string()),
                ("C".to_string(), "x".to_string()),
                ("D".to_string(), String::new()),
            ]
        );
    }

    #[test]
    fn unknown_provider_migrates_and_unknown_model_falls_back() {
        let saved = persisted(&[
            ("embeddings_provider", json!("jina")),
            ("smart_search_model", json!("nope")),
            ("data_dir", json!("/nonexistent-bento/data")),
        ]);
        let snapshot = resolve_effective_settings(&saved, &HashMap::new(), "desktop", None);
        assert_eq!(
            snapshot.values.get("embeddings_provider").unwrap().value,
            Some(json!("disabled"))
        );
        let model = snapshot.values.get("smart_search_model").unwrap();
        assert_eq!(
            model.value.clone().map(|value| display_str(&value)),
            Some(platform_default("smart_search_model", "auto").clone()).map(|value| display_str(&value))
        );
    }

    #[test]
    fn android_platform_keeps_managed_and_its_own_defaults() {
        let saved = persisted(&[("embeddings_provider", json!("managed"))]);
        let snapshot = resolve_effective_settings(&saved, &environ(&[("BENTO_PLATFORM", "android")]), "desktop", None);
        assert_eq!(
            snapshot.values.get("embeddings_provider").unwrap().value,
            Some(json!("managed"))
        );
        assert_eq!(snapshot.values.get("ocr_provider").unwrap().value, Some(json!("mlkit")));
    }

    #[test]
    fn restart_plan_takes_the_strongest_mode() {
        let snapshot = resolve_effective_settings(&PersistedSettings::default(), &HashMap::new(), "desktop", None);
        let values: HashMap<String, Value> = [
            ("worker_concurrency".to_string(), json!(2)),
            ("data_dir".to_string(), json!("/srv/x")),
        ]
        .into_iter()
        .collect();
        let plan = restart_plan(&snapshot, &values, &HashMap::new());
        assert_eq!(plan.mode, SettingApplyMode::RestartApp);
        assert_eq!(
            plan.affected_keys,
            vec!["data_dir".to_string(), "worker_concurrency".to_string()]
        );
        assert_eq!(
            plan.services,
            vec!["desktop".to_string(), "api".to_string(), "worker".to_string()]
        );
        let unchanged: HashMap<String, Value> = [("worker_concurrency".to_string(), json!(1))].into_iter().collect();
        assert_eq!(
            restart_plan(&snapshot, &unchanged, &HashMap::new()).mode,
            SettingApplyMode::Live
        );
    }

    #[test]
    fn relative_model_paths_hang_off_the_data_dir_parent() {
        let resolved = resolve_model_path("models/m.gguf", "/srv/bento/data");
        assert!(resolved.ends_with("srv/bento/models/m.gguf"));
        let absolute = std::env::temp_dir().canonicalize().unwrap().join("m.gguf");
        assert_eq!(resolve_model_path(absolute.to_str().unwrap(), "/srv/data"), absolute);
    }
}

#[cfg(test)]
#[path = "settings_contracts_tests.rs"]
mod contracts_tests;

#[cfg(test)]
#[path = "settings_smart_search_tests.rs"]
mod smart_search_tests;

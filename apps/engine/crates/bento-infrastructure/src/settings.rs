//! The process settings (`Settings`) and how they are loaded: environment
//! variables (names and aliases, case-insensitive), the saved rows of the settings table
//! (`<DATA_DIR>/db/bento.sqlite3`) and the precedence of `docs/architecture/desktop-runtime-settings.md`, resolved by
//! `bento_application::settings::resolve_effective_settings`. `get_settings()` is the process-wide entry point.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use once_cell::sync::Lazy;
use parking_lot::Mutex;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use bento_application::settings::{display_str, expand_user, resolve_effective_settings, resolve_model_path};
use bento_domain::settings::{EffectiveSettingsSnapshot, PersistedSettings, SecretReferenceMutation};
use bento_domain::settings_registry::{
    DEFAULT_EMBEDDING_DIMENSIONS, DEFAULT_SMART_SEARCH_MODEL_ID, LEGACY_CUSTOM_MODEL_PATH, SETTINGS_BY_KEY,
    SETTINGS_REGISTRY, embeddings_provider_choices,
};
use bento_domain::smart_search::{
    EMBEDDINGS_PROVIDER_CHOICES, follows_smart_search_status, migrate_embeddings_provider,
};

/// Settings that fail validation (pydantic `ValidationError`/`ValueError`), or an unknown setting key (`KeyError`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SettingsError {
    #[error("{count} validation error(s) for Settings: {}", .messages.join("; "))]
    Validation { count: usize, messages: Vec<String> },
    #[error("{0}")]
    Invalid(String),
    #[error("unknown setting: {0}")]
    UnknownSetting(String),
}

/// The process settings. Field names, environment aliases, defaults and constraints keep the names and values earlier
/// Bento versions used; `Literal[...]` fields are plain strings validated against their choices.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    pub app_name: String,
    pub app_version: String,
    pub environment: String,
    /// `headless` or `desktop`.
    pub runtime_mode: String,
    /// `auto` or `android`.
    pub platform: String,
    pub device_name: String,
    /// `local`, `telegram` or `fake`.
    pub storage_backend: String,
    pub host: String,
    pub api_port: i64,
    pub web_port: i64,
    pub worker_concurrency: i64,
    /// Build configuration; never printed (`repr=False`).
    pub telegram_api_id: Option<String>,
    pub telegram_api_hash: Option<String>,
    /// `disabled`, `mock`, `rapidocr` or `mlkit`.
    pub ocr_provider: String,
    /// `disabled`, `managed`, `custom` or `mock`.
    pub embeddings_provider: String,
    pub smart_search_model: String,
    pub custom_model_path: String,
    pub custom_mmproj_path: String,
    pub custom_query_prefix: String,
    pub custom_document_prefix: String,
    /// `auto`, `mean`, `last` or `cls`.
    pub custom_pooling: String,
    pub embedding_dimensions: i64,
    pub llama_server_path: String,
    /// External server; when set, Bento spawns no llama-server of its own.
    pub embedding_server_url: String,
    pub embedding_threads: i64,
    pub data_dir: String,
    pub telegram_parallel_transfers: i64,
    pub telegram_part_size_mb: i64,
    pub relay_url: String,
    pub public_site_url: String,
    pub inbox_keep_hours: i64,
    pub trash_retention_days: i64,
    pub cache_max_gb: f64,
    pub backup_pause_on_battery: bool,
    pub backup_bandwidth_limit_kbps: i64,
    pub backup_wifi_only: bool,
    pub backup_videos_on_metered: bool,
    pub backup_only_charging: bool,
    /// Make 720p playback copies of large videos (`docs/architecture/video-playback-copies.md`).
    pub video_playback_copies: bool,
    pub ocr_requires_charging: bool,
    pub index_peer_assets: bool,
    pub fake_telegram_dir: String,
    pub fake_telegram_url: String,
    /// Shared spaces (`docs/design/shared-spaces.md`), on by default. Only the environment turns them off: not in
    /// the settings registry, so neither `/settings` nor saved rows know it.
    pub spaces_enabled: bool,
    /// Set by the settings resolver; public so `Settings { .., ..Settings::default() }` works outside this module.
    #[serde(skip)]
    pub settings_snapshot: Option<EffectiveSettingsSnapshot>,
}

const REDACTED_FIELDS: &[&str] = &["telegram_api_id", "telegram_api_hash"];

impl fmt::Debug for Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = f.debug_struct("Settings");
        if let Ok(Value::Object(fields)) = serde_json::to_value(self) {
            for (name, value) in &fields {
                if !REDACTED_FIELDS.contains(&name.as_str()) {
                    debug.field(name, value);
                }
            }
        }
        debug.finish_non_exhaustive()
    }
}

/// How a field validates its input (pydantic lax mode).
#[derive(Debug, Clone, Copy)]
enum FieldKind {
    Str,
    OptionalStr,
    Int { minimum: i64, maximum: i64 },
    Float { minimum: f64, maximum: f64 },
    Bool,
    Literal(&'static [&'static str]),
}

#[derive(Debug, Clone, Copy)]
struct FieldSpec {
    name: &'static str,
    /// `validation_alias` choices in priority order; empty = the field name (pydantic-settings env default).
    aliases: &'static [&'static str],
    kind: FieldKind,
}

const fn field(name: &'static str, aliases: &'static [&'static str], kind: FieldKind) -> FieldSpec {
    FieldSpec { name, aliases, kind }
}

const INT_PORT: FieldKind = FieldKind::Int {
    minimum: 1,
    maximum: 65535,
};

const FIELDS: &[FieldSpec] = &[
    field("app_name", &[], FieldKind::Str),
    field("app_version", &[], FieldKind::Str),
    field("environment", &[], FieldKind::Str),
    field(
        "runtime_mode",
        &["BENTO_RUNTIME_MODE", "runtime_mode"],
        FieldKind::Literal(&["headless", "desktop"]),
    ),
    field(
        "platform",
        &["BENTO_PLATFORM", "platform"],
        FieldKind::Literal(&["auto", "android", "ios"]),
    ),
    field("device_name", &["BENTO_DEVICE_NAME", "device_name"], FieldKind::Str),
    field(
        "storage_backend",
        &[],
        FieldKind::Literal(&["local", "telegram", "fake"]),
    ),
    field("host", &[], FieldKind::Str),
    field("api_port", &[], INT_PORT),
    field("web_port", &[], INT_PORT),
    field("worker_concurrency", &[], FieldKind::Int { minimum: 1, maximum: 8 }),
    field(
        "telegram_api_id",
        &["BENTO_TELEGRAM_API_ID", "telegram_api_id"],
        FieldKind::OptionalStr,
    ),
    field(
        "telegram_api_hash",
        &["BENTO_TELEGRAM_API_HASH", "telegram_api_hash"],
        FieldKind::OptionalStr,
    ),
    field(
        "ocr_provider",
        &["OCR_PROVIDER", "BENTO_OCR_PROVIDER", "ocr_provider"],
        FieldKind::Literal(&["disabled", "mock", "rapidocr", "mlkit"]),
    ),
    field(
        "embeddings_provider",
        &["EMBEDDINGS_PROVIDER", "BENTO_EMBEDDING_PROVIDER", "embeddings_provider"],
        FieldKind::Literal(&["disabled", "managed", "custom", "mock"]),
    ),
    field(
        "smart_search_model",
        &["BENTO_SMART_SEARCH_MODEL", "smart_search_model"],
        FieldKind::Str,
    ),
    field(
        "custom_model_path",
        &[
            "BENTO_CUSTOM_MODEL_PATH",
            "JINA_MODEL_PATH",
            "BENTO_EMBEDDING_MODEL_PATH",
            "custom_model_path",
            "jina_model_path",
        ],
        FieldKind::Str,
    ),
    field(
        "custom_mmproj_path",
        &["BENTO_CUSTOM_MMPROJ_PATH", "custom_mmproj_path"],
        FieldKind::Str,
    ),
    field(
        "custom_query_prefix",
        &["BENTO_CUSTOM_QUERY_PREFIX", "custom_query_prefix"],
        FieldKind::Str,
    ),
    field(
        "custom_document_prefix",
        &["BENTO_CUSTOM_DOCUMENT_PREFIX", "custom_document_prefix"],
        FieldKind::Str,
    ),
    field(
        "custom_pooling",
        &["BENTO_CUSTOM_POOLING", "custom_pooling"],
        FieldKind::Literal(&["auto", "mean", "last", "cls"]),
    ),
    field(
        "embedding_dimensions",
        &["BENTO_EMBEDDING_DIMENSIONS", "embedding_dimensions"],
        FieldKind::Int {
            minimum: 1,
            maximum: 65536,
        },
    ),
    field(
        "llama_server_path",
        &["BENTO_LLAMA_SERVER_BINARY", "llama_server_path"],
        FieldKind::Str,
    ),
    field(
        "embedding_server_url",
        &["BENTO_EMBEDDING_SERVER_URL", "embedding_server_url"],
        FieldKind::Str,
    ),
    field(
        "embedding_threads",
        &["BENTO_EMBEDDING_THREADS", "embedding_threads"],
        FieldKind::Int {
            minimum: 1,
            maximum: 64,
        },
    ),
    field("data_dir", &[], FieldKind::Str),
    field(
        "telegram_parallel_transfers",
        &["BENTO_TELEGRAM_PARALLEL_TRANSFERS", "telegram_parallel_transfers"],
        FieldKind::Int { minimum: 1, maximum: 4 },
    ),
    field(
        "telegram_part_size_mb",
        &["BENTO_TELEGRAM_PART_SIZE_MB", "telegram_part_size_mb"],
        FieldKind::Int {
            minimum: 64,
            maximum: 1950,
        },
    ),
    field("relay_url", &["BENTO_RELAY_URL", "relay_url"], FieldKind::Str),
    field(
        "public_site_url",
        &["BENTO_PUBLIC_SITE_URL", "public_site_url"],
        FieldKind::Str,
    ),
    field(
        "inbox_keep_hours",
        &["BENTO_INBOX_KEEP_HOURS", "inbox_keep_hours"],
        FieldKind::Int {
            minimum: 0,
            maximum: 720,
        },
    ),
    field(
        "trash_retention_days",
        &["BENTO_TRASH_RETENTION_DAYS", "trash_retention_days"],
        FieldKind::Int {
            minimum: 1,
            maximum: 365,
        },
    ),
    field(
        "cache_max_gb",
        &["BENTO_CACHE_MAX_GB", "cache_max_gb"],
        FieldKind::Float {
            minimum: 1.0,
            maximum: 2048.0,
        },
    ),
    field(
        "backup_pause_on_battery",
        &["BENTO_BACKUP_PAUSE_ON_BATTERY", "backup_pause_on_battery"],
        FieldKind::Bool,
    ),
    field(
        "backup_bandwidth_limit_kbps",
        &["BENTO_BACKUP_BANDWIDTH_LIMIT_KBPS", "backup_bandwidth_limit_kbps"],
        FieldKind::Int {
            minimum: 0,
            maximum: 1_000_000,
        },
    ),
    field(
        "backup_wifi_only",
        &["BENTO_BACKUP_WIFI_ONLY", "backup_wifi_only"],
        FieldKind::Bool,
    ),
    field(
        "backup_videos_on_metered",
        &["BENTO_BACKUP_VIDEOS_ON_METERED", "backup_videos_on_metered"],
        FieldKind::Bool,
    ),
    field(
        "backup_only_charging",
        &["BENTO_BACKUP_ONLY_CHARGING", "backup_only_charging"],
        FieldKind::Bool,
    ),
    field(
        "video_playback_copies",
        &["BENTO_VIDEO_PLAYBACK_COPIES", "video_playback_copies"],
        FieldKind::Bool,
    ),
    field(
        "ocr_requires_charging",
        &["BENTO_OCR_REQUIRES_CHARGING", "ocr_requires_charging"],
        FieldKind::Bool,
    ),
    field(
        "index_peer_assets",
        &["BENTO_INDEX_PEER_ASSETS", "index_peer_assets"],
        FieldKind::Bool,
    ),
    field(
        "fake_telegram_dir",
        &["BENTO_FAKE_TELEGRAM_DIR", "fake_telegram_dir"],
        FieldKind::Str,
    ),
    field(
        "fake_telegram_url",
        &["BENTO_FAKE_TELEGRAM_URL", "fake_telegram_url"],
        FieldKind::Str,
    ),
];

const SPACES_ENABLED: &str = "spaces_enabled";
const SPACES_ENABLED_ENV: &str = "BENTO_SPACES_ENABLED";

/// Fields without a registry definition: the environment is their only source.
const UNREGISTERED_FIELDS: &[FieldSpec] = &[field(
    SPACES_ENABLED,
    &[SPACES_ENABLED_ENV, SPACES_ENABLED],
    FieldKind::Bool,
)];

/// The default of a field (`embedding_threads` follows the registry's CPU rule).
fn field_default(name: &str) -> Value {
    match name {
        "app_name" => Value::from("Bento"),
        "app_version" => Value::from(bento_domain::APP_VERSION),
        "environment" => Value::from("local"),
        "runtime_mode" => Value::from("headless"),
        "platform" => Value::from("auto"),
        "storage_backend" => Value::from("telegram"),
        "host" => Value::from("127.0.0.1"),
        "api_port" => Value::from(8000),
        "web_port" => Value::from(5173),
        "worker_concurrency" => Value::from(1),
        "telegram_api_id" | "telegram_api_hash" => Value::Null,
        "ocr_provider" | "embeddings_provider" => Value::from("disabled"),
        "smart_search_model" => Value::from(DEFAULT_SMART_SEARCH_MODEL_ID.to_string()),
        "custom_pooling" => Value::from("auto"),
        "embedding_dimensions" => Value::from(i64::from(DEFAULT_EMBEDDING_DIMENSIONS)),
        "embedding_threads" => SETTINGS_BY_KEY
            .get("embedding_threads")
            .map(|definition| definition.default.clone())
            .unwrap_or_else(|| Value::from(1)),
        "data_dir" => Value::from("/app/data"),
        "telegram_parallel_transfers" => Value::from(3),
        "telegram_part_size_mb" => Value::from(512),
        "inbox_keep_hours" => Value::from(24),
        "trash_retention_days" => Value::from(30),
        "cache_max_gb" => Value::from(10.0),
        "backup_pause_on_battery" | "index_peer_assets" | "video_playback_copies" | SPACES_ENABLED => Value::Bool(true),
        "backup_bandwidth_limit_kbps" => Value::from(0),
        "backup_wifi_only" | "backup_videos_on_metered" | "backup_only_charging" | "ocr_requires_charging" => {
            Value::Bool(false)
        }
        _ => Value::from(""),
    }
}

/// The registered field names of `Settings` (pydantic `model_fields`).
pub fn settings_field_names() -> Vec<&'static str> {
    FIELDS.iter().map(|spec| spec.name).collect()
}

fn env_names(spec: &FieldSpec) -> Vec<&'static str> {
    if spec.aliases.is_empty() {
        vec![spec.name]
    } else {
        spec.aliases.to_vec()
    }
}

/// pydantic-settings reads the environment case-insensitively.
fn lowercase_environment(environ: &HashMap<String, String>) -> HashMap<String, String> {
    environ
        .iter()
        .map(|(key, value)| (key.to_lowercase(), value.clone()))
        .collect()
}

/// Init keyword arguments by field name (`populate_by_name`) or by any alias.
fn init_value<'a>(init: &'a Map<String, Value>, spec: &FieldSpec) -> Option<&'a Value> {
    if let Some(value) = init.get(spec.name) {
        return Some(value);
    }
    spec.aliases.iter().find_map(|alias| init.get(*alias))
}

fn parse_int_text(text: &str) -> Option<i64> {
    let trimmed = text.trim();
    if let Ok(value) = trimmed.parse::<i64>() {
        return Some(value);
    }
    // pydantic accepts `"8000.0"`-style integers.
    let value: f64 = trimmed.parse().ok()?;
    if value.is_finite() && value == value.trunc() {
        Some(value as i64)
    } else {
        None
    }
}

fn validate_field(spec: &FieldSpec, raw: &Value) -> Result<Value, String> {
    let name = spec.name;
    match spec.kind {
        FieldKind::Str => match raw {
            Value::String(text) => Ok(Value::String(text.clone())),
            _ => Err(format!("{name}: Input should be a valid string")),
        },
        FieldKind::OptionalStr => match raw {
            Value::Null => Ok(Value::Null),
            Value::String(text) => Ok(Value::String(text.clone())),
            _ => Err(format!("{name}: Input should be a valid string")),
        },
        FieldKind::Literal(choices) => match raw {
            Value::String(text) if choices.contains(&text.as_str()) => Ok(Value::String(text.clone())),
            _ => Err(format!(
                "{name}: Input should be {}",
                choices
                    .iter()
                    .map(|choice| format!("'{choice}'"))
                    .collect::<Vec<_>>()
                    .join(" or ")
            )),
        },
        FieldKind::Int { minimum, maximum } => {
            let value = match raw {
                Value::Bool(flag) => Some(i64::from(*flag)),
                Value::Number(number) => number.as_i64().or_else(|| {
                    number
                        .as_f64()
                        .filter(|value| value.is_finite() && *value == value.trunc())
                        .map(|value| value as i64)
                }),
                Value::String(text) => parse_int_text(text),
                _ => None,
            };
            let Some(value) = value else {
                return Err(format!("{name}: Input should be a valid integer"));
            };
            if value < minimum {
                return Err(format!("{name}: Input should be greater than or equal to {minimum}"));
            }
            if value > maximum {
                return Err(format!("{name}: Input should be less than or equal to {maximum}"));
            }
            Ok(Value::from(value))
        }
        FieldKind::Float { minimum, maximum } => {
            let value = match raw {
                Value::Bool(flag) => Some(if *flag { 1.0 } else { 0.0 }),
                Value::Number(number) => number.as_f64(),
                Value::String(text) => text.trim().parse::<f64>().ok(),
                _ => None,
            };
            let Some(value) = value.filter(|value| !value.is_nan()) else {
                return Err(format!("{name}: Input should be a valid number"));
            };
            if value < minimum {
                return Err(format!("{name}: Input should be greater than or equal to {minimum}"));
            }
            if value > maximum {
                return Err(format!("{name}: Input should be less than or equal to {maximum}"));
            }
            Ok(serde_json::Number::from_f64(value)
                .map(Value::Number)
                .unwrap_or(Value::Null))
        }
        FieldKind::Bool => {
            let value = match raw {
                Value::Bool(flag) => Some(*flag),
                Value::Number(number) => match number.as_f64() {
                    Some(value) if value == 0.0 => Some(false),
                    Some(value) if value == 1.0 => Some(true),
                    _ => None,
                },
                Value::String(text) => match text.trim().to_lowercase().as_str() {
                    "0" | "off" | "f" | "false" | "n" | "no" => Some(false),
                    "1" | "on" | "t" | "true" | "y" | "yes" => Some(true),
                    _ => None,
                },
                _ => None,
            };
            value
                .map(Value::Bool)
                .ok_or_else(|| format!("{name}: Input should be a valid boolean"))
        }
    }
}

/// `_legacy_embeddings_provider`: a leftover `jina` (an old `.env` or environment) follows the `0009` rule:
/// `custom` when its model file exists, otherwise `disabled`. The settings resolver applies the same rule to saved
/// rows.
fn legacy_embeddings_provider(data: &mut Map<String, Value>) {
    let Some(provider) = data.get("embeddings_provider").cloned() else {
        return;
    };
    let known = matches!(&provider, Value::String(text) if EMBEDDINGS_PROVIDER_CHOICES.iter().any(|choice| AsRef::<str>::as_ref(choice) == text));
    if known {
        return;
    }
    let configured = data
        .get("custom_model_path")
        .filter(|value| !value.is_null())
        .map(|value| display_str(value).trim().to_string())
        .unwrap_or_default();
    let candidate = if configured.is_empty() {
        LEGACY_CUSTOM_MODEL_PATH.to_string()
    } else {
        configured.clone()
    };
    let data_dir = data
        .get("data_dir")
        .filter(|value| !value.is_null() && display_str(value) != "")
        .map(display_str)
        .unwrap_or_else(|| "/app/data".to_string());
    let exists = resolve_model_path(&candidate, &data_dir).is_file();
    let previous = if provider.is_null() {
        String::new()
    } else {
        display_str(&provider)
    };
    data.insert(
        "embeddings_provider".to_string(),
        Value::String(migrate_embeddings_provider(&previous, exists).to_string()),
    );
    if exists && configured.is_empty() {
        data.insert(
            "custom_model_path".to_string(),
            Value::String(LEGACY_CUSTOM_MODEL_PATH.to_string()),
        );
    }
}

impl Settings {
    /// `Settings(**init)` against an explicit environment: init keyword arguments win, then the environment
    /// (aliases in order, case-insensitive), then the defaults. Then the validators run.
    pub fn from_sources(init: &Map<String, Value>, environ: &HashMap<String, String>) -> Result<Self, SettingsError> {
        let lowered = lowercase_environment(environ);
        let mut data = Map::new();
        for spec in FIELDS.iter().chain(UNREGISTERED_FIELDS) {
            if let Some(value) = init_value(init, spec) {
                data.insert(spec.name.to_string(), value.clone());
                continue;
            }
            let from_env = env_names(spec)
                .into_iter()
                .find_map(|alias| lowered.get(&alias.to_lowercase()));
            if let Some(value) = from_env {
                data.insert(spec.name.to_string(), Value::String(value.clone()));
            }
        }
        legacy_embeddings_provider(&mut data);

        let mut validated = Map::new();
        let mut messages = Vec::new();
        for spec in FIELDS.iter().chain(UNREGISTERED_FIELDS) {
            let raw = data.get(spec.name).cloned().unwrap_or_else(|| field_default(spec.name));
            match validate_field(spec, &raw) {
                Ok(value) => {
                    validated.insert(spec.name.to_string(), value);
                }
                Err(message) => messages.push(message),
            }
        }
        if !messages.is_empty() {
            return Err(SettingsError::Validation {
                count: messages.len(),
                messages,
            });
        }
        // `_known_smart_search_model`
        let model = validated
            .get("smart_search_model")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let known_model = SETTINGS_BY_KEY.get("smart_search_model").is_some_and(|definition| {
            definition
                .choices
                .iter()
                .any(|choice| AsRef::<str>::as_ref(choice) == model)
        });
        if !known_model {
            validated.insert(
                "smart_search_model".to_string(),
                Value::from(DEFAULT_SMART_SEARCH_MODEL_ID.to_string()),
            );
        }
        let settings: Settings = serde_json::from_value(Value::Object(validated))
            .map_err(|error| SettingsError::Invalid(error.to_string()))?;
        settings.fake_backend_is_development_only()?;
        Ok(settings)
    }

    /// `Settings(**init)`: init keyword arguments over the process environment.
    pub fn from_init(init: &Map<String, Value>) -> Result<Self, SettingsError> {
        Self::from_sources(init, &process_environment())
    }

    /// `Settings()`: the process environment over the defaults.
    pub fn new() -> Result<Self, SettingsError> {
        Self::from_init(&Map::new())
    }

    fn fake_backend_is_development_only(&self) -> Result<(), SettingsError> {
        if self.storage_backend == "fake" && self.environment == "production" {
            return Err(SettingsError::Invalid(
                "The fake Telegram backend cannot be used in production".to_string(),
            ));
        }
        if !self.fake_telegram_url.trim().is_empty() && self.environment == "production" {
            return Err(SettingsError::Invalid(
                "The remote fake Telegram cloud cannot be used in production".to_string(),
            ));
        }
        Ok(())
    }

    /// Bento's own Telegram application credentials (build configuration) are available.
    pub fn telegram_credentials_present(&self) -> bool {
        [&self.telegram_api_id, &self.telegram_api_hash]
            .iter()
            .all(|value| value.as_deref().is_some_and(|text| !text.trim().is_empty()))
    }

    /// The configured backend can reach a Telegram account: the simulator, or MTProto with build credentials.
    pub fn telegram_configured(&self) -> bool {
        if self.storage_backend == "fake" {
            return true;
        }
        self.storage_backend == "telegram" && self.telegram_credentials_present()
    }

    pub fn effective_snapshot(&self) -> Option<&EffectiveSettingsSnapshot> {
        self.settings_snapshot.as_ref()
    }

    /// Deprecated read-only alias of `custom_model_path` for code written before Stage 24.
    pub fn jina_model_path(&self) -> &str {
        &self.custom_model_path
    }

    /// The plain field values (pydantic `model_dump()`), without the snapshot.
    pub fn model_dump(&self) -> Map<String, Value> {
        match serde_json::to_value(self) {
            Ok(Value::Object(fields)) => fields,
            _ => Map::new(),
        }
    }
}

impl Default for Settings {
    /// The class defaults, without reading the environment.
    fn default() -> Self {
        Self::from_sources(&Map::new(), &HashMap::new()).expect("the Settings defaults are valid")
    }
}

fn process_environment() -> HashMap<String, String> {
    std::env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        .collect()
}

/// `fake_telegram_dir`, or `<data_dir>/fake-telegram` when empty.
pub fn fake_telegram_directory(settings: &Settings) -> PathBuf {
    let configured = settings.fake_telegram_dir.trim();
    if configured.is_empty() {
        PathBuf::from(&settings.data_dir).join("fake-telegram")
    } else {
        expand_user(configured)
    }
}

pub fn settings_database_path(settings: &Settings) -> PathBuf {
    PathBuf::from(&settings.data_dir).join("db").join("bento.sqlite3")
}

fn table_names(connection: &Connection) -> rusqlite::Result<HashSet<String>> {
    let mut statement = connection.prepare("SELECT name FROM sqlite_master WHERE type = 'table'")?;
    let names = statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    Ok(names)
}

fn text_of(value: ValueRef<'_>) -> Option<String> {
    match value {
        ValueRef::Null => None,
        ValueRef::Integer(number) => Some(number.to_string()),
        ValueRef::Real(number) => Some(display_str(&Value::from(number))),
        ValueRef::Text(bytes) | ValueRef::Blob(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
    }
}

fn read_persisted_settings(database_path: &Path) -> rusqlite::Result<PersistedSettings> {
    let connection = Connection::open(database_path)?;
    let tables = table_names(&connection)?;
    if !tables.contains("settings") {
        return Ok(PersistedSettings::default());
    }
    let mut values: HashMap<String, String> = HashMap::new();
    {
        let mut statement = connection.prepare("SELECT key, value FROM settings")?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let key: String = row.get(0)?;
            if let Some(value) = text_of(row.get_ref(1)?) {
                values.insert(key, value);
            }
        }
    }
    let mut revision = 0_i64;
    if tables.contains("settings_meta") {
        let mut statement = connection.prepare("SELECT revision FROM settings_meta WHERE id = 1")?;
        let mut rows = statement.query([])?;
        if let Some(row) = rows.next()? {
            revision = row.get::<_, Option<i64>>(0)?.unwrap_or(0);
        }
    }
    let mut references: HashMap<String, SecretReferenceMutation> = HashMap::new();
    if tables.contains("setting_secret_references") {
        let mut statement = connection.prepare("SELECT key, reference, configured FROM setting_secret_references")?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let key: String = row.get(0)?;
            let reference: Option<String> = row.get(1)?;
            let configured: Option<i64> = row.get(2)?;
            references.insert(
                key,
                SecretReferenceMutation {
                    reference,
                    configured: configured.unwrap_or(0) != 0,
                },
            );
        }
    }
    Ok(PersistedSettings {
        revision,
        values: values.into_iter().collect(),
        secret_references: references.into_iter().collect(),
    })
}

pub fn load_persisted_settings(database_path: &Path) -> PersistedSettings {
    if !database_path.is_file() {
        return PersistedSettings::default();
    }
    read_persisted_settings(database_path).unwrap_or_default()
}

/// The environment or a policy pins `key` (from the snapshot taken at startup; locks never change at run time).
pub fn setting_locked(settings: &Settings, key: &str) -> bool {
    settings
        .effective_snapshot()
        .and_then(|snapshot| snapshot.values.get(key))
        .is_some_and(|item| item.locked)
}

/// The raw saved value of one setting, or `None` (no database, no table or no row). One indexed read.
pub fn load_persisted_setting(database_path: &Path, key: &str) -> Option<String> {
    if !database_path.is_file() {
        return None;
    }
    let path = database_path
        .canonicalize()
        .unwrap_or_else(|_| database_path.to_path_buf());
    let connection = Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    let mut statement = connection.prepare("SELECT value FROM settings WHERE key = ?1").ok()?;
    let mut rows = statement.query([key]).ok()?;
    let row = rows.next().ok()??;
    let value = row.get_ref(0).ok()?;
    Some(text_of(value).unwrap_or_else(|| "None".to_string()))
}

/// A setting as in effect now, re-read on every call where the saved row may change without a restart.
pub type LiveSetting<T> = Arc<dyn Fn() -> T + Send + Sync>;

/// `embeddings_provider` as in effect now, for processes that outlive a change to it: the smart search activation
/// writes `managed` and removal writes `disabled` without restarting the API or the worker.
///
/// Only where the worker follows the smart search status too (`follows_smart_search_status`); elsewhere, and for a
/// locked value, it is the startup value. Otherwise the saved row wins, and an unknown or missing row falls back to
/// the startup value. Cheap enough to call per request (one indexed SQLite read).
pub fn live_embeddings_provider(settings: &Settings) -> LiveSetting<String> {
    let startup = settings.embeddings_provider.clone();
    let locked = setting_locked(settings, "embeddings_provider");
    if locked || !follows_smart_search_status(&startup, locked, embeddings_provider_choices(&settings.platform)) {
        return Arc::new(move || startup.clone());
    }
    let database_path = settings_database_path(settings);
    Arc::new(move || {
        let Some(raw) = load_persisted_setting(&database_path, "embeddings_provider") else {
            return startup.clone();
        };
        match deserialize_setting_value("embeddings_provider", &raw) {
            Ok(Value::String(value))
                if EMBEDDINGS_PROVIDER_CHOICES
                    .iter()
                    .any(|choice| AsRef::<str>::as_ref(choice) == value) =>
            {
                value
            }
            _ => startup.clone(),
        }
    })
}

/// `index_peer_assets` as in effect now (Apply.LIVE): always false on Android; otherwise reads the saved row when
/// unlocked so flipping the toggle in Settings takes effect without restarting the worker.
pub fn live_index_peer_assets(settings: &Settings) -> LiveSetting<bool> {
    if bento_domain::settings_registry::is_phone(&settings.platform) {
        return Arc::new(|| false);
    }
    let startup = settings.index_peer_assets;
    if setting_locked(settings, "index_peer_assets") {
        return Arc::new(move || startup);
    }
    let database_path = settings_database_path(settings);
    Arc::new(move || {
        let Some(raw) = load_persisted_setting(&database_path, "index_peer_assets") else {
            return startup;
        };
        match deserialize_setting_value("index_peer_assets", &raw) {
            Ok(Value::Bool(value)) => value,
            _ => startup,
        }
    })
}

/// `video_playback_copies` as in effect now (Apply.LIVE): the saved row when unlocked, so turning it off stops the
/// worker's backfill without a restart.
pub fn live_video_playback_copies(settings: &Settings) -> LiveSetting<bool> {
    let startup = settings.video_playback_copies;
    if setting_locked(settings, "video_playback_copies") {
        return Arc::new(move || startup);
    }
    let database_path = settings_database_path(settings);
    Arc::new(move || {
        let Some(raw) = load_persisted_setting(&database_path, "video_playback_copies") else {
            return startup;
        };
        match deserialize_setting_value("video_playback_copies", &raw) {
            Ok(Value::Bool(value)) => value,
            _ => startup,
        }
    })
}

/// Non-secret build configuration that desktop main forwards from `resources/build-config.json`
/// (setting key, environment name).
pub const DESKTOP_BUILD_SETTINGS: &[(&str, &str)] = &[
    ("relay_url", "BENTO_RELAY_URL"),
    ("public_site_url", "BENTO_PUBLIC_SITE_URL"),
];

/// Desktop reads no other environment, so these become policy (locked) when the build provides them.
///
/// Without this a packaged desktop app ran with the relay disabled and without the public join site.
pub fn desktop_build_policy(environ: &HashMap<String, String>) -> HashMap<String, String> {
    let mut values = HashMap::new();
    for (key, alias) in DESKTOP_BUILD_SETTINGS {
        let value = environ.get(*alias).map(|value| value.trim()).unwrap_or_default();
        if !value.is_empty() {
            values.insert((*key).to_string(), value.to_string());
        }
    }
    values
}

/// `load_effective_settings(base, environ=..., persisted=...)`: the effective snapshot (policy, environment,
/// saved rows, defaults) applied on top of `base` (default `Settings()`), with secrets taken only from the
/// inherited environment.
pub fn load_effective_settings(
    base: Option<Settings>,
    environ: Option<&HashMap<String, String>>,
    persisted: Option<PersistedSettings>,
) -> Result<Settings, SettingsError> {
    load_effective_settings_with(base, environ, persisted, &process_environment())
}

/// `load_effective_settings` with an explicit process environment (what `Settings(**values)` falls back to).
pub fn load_effective_settings_with(
    base: Option<Settings>,
    environ: Option<&HashMap<String, String>>,
    persisted: Option<PersistedSettings>,
    process_env: &HashMap<String, String>,
) -> Result<Settings, SettingsError> {
    let initial = match base {
        Some(settings) => settings,
        None => Settings::from_sources(&Map::new(), process_env)?,
    };
    let mut saved = persisted.unwrap_or_else(|| load_persisted_settings(&settings_database_path(&initial)));
    if initial.runtime_mode == "desktop" {
        let mut values = saved.values.clone();
        values.insert(
            "data_dir".to_string(),
            serialize_setting_value("data_dir", &Value::from(initial.data_dir.clone()))?,
        );
        saved = PersistedSettings {
            revision: saved.revision,
            values,
            secret_references: saved.secret_references.clone(),
        };
    }
    let environment = environ.unwrap_or(process_env);
    let mut policy_values = Map::new();
    policy_values.insert("runtime_mode".to_string(), Value::from(initial.runtime_mode.clone()));
    if initial.runtime_mode == "desktop" {
        policy_values.insert("host".to_string(), Value::from(initial.host.clone()));
        policy_values.insert("api_port".to_string(), Value::from(initial.api_port));
        policy_values.insert("web_port".to_string(), Value::from(initial.web_port));
        for (key, value) in desktop_build_policy(environment) {
            policy_values.insert(key, Value::String(value));
        }
    }
    let snapshot = resolve_effective_settings(&saved, environment, &initial.runtime_mode, Some(&policy_values));
    let mut values: Map<String, Value> = Map::new();
    for (key, value) in snapshot.plain_values() {
        values.insert(key.to_string(), Value::from(value));
    }
    // Secret material can only enter the process through inherited environment.
    for definition in SETTINGS_REGISTRY.iter() {
        if !definition.secret {
            continue;
        }
        for alias in definition.env_aliases.iter() {
            let alias: &str = alias.as_ref();
            if let Some(raw) = environment.get(alias).filter(|raw| !raw.is_empty()) {
                let key: &str = definition.key.as_ref();
                values.insert(key.to_string(), Value::String(raw.clone()));
                break;
            }
        }
    }
    let spaces_enabled = match environment.get(SPACES_ENABLED_ENV) {
        Some(raw) => Value::String(raw.clone()),
        None => Value::Bool(initial.spaces_enabled),
    };
    values.insert(SPACES_ENABLED.to_string(), spaces_enabled);
    let mut resolved = Settings::from_sources(&values, process_env)?;
    resolved.settings_snapshot = Some(snapshot);
    Ok(resolved)
}

pub fn serialize_setting_value(key: &str, value: &Value) -> Result<String, SettingsError> {
    if SETTINGS_BY_KEY.get(key).is_none() {
        return Err(SettingsError::UnknownSetting(key.to_string()));
    }
    Ok(serde_json::to_string(value).unwrap_or_else(|_| "null".to_string()))
}

pub fn deserialize_setting_value(key: &str, value: &str) -> Result<Value, SettingsError> {
    if SETTINGS_BY_KEY.get(key).is_none() {
        return Err(SettingsError::UnknownSetting(key.to_string()));
    }
    Ok(serde_json::from_str(value).unwrap_or_else(|_| Value::String(value.to_string())))
}

static INSTALLED: Lazy<Mutex<Option<Arc<Settings>>>> = Lazy::new(|| Mutex::new(None));
static CACHED: Lazy<Mutex<Option<Arc<Settings>>>> = Lazy::new(|| Mutex::new(None));

/// Make `get_settings()` return `settings` for the whole process (embedded hosts such as the Android engine build
/// `Settings` explicitly: no environment, no `.env`). `None` restores environment-based loading.
pub fn install_settings(settings: Option<Settings>) {
    *INSTALLED.lock() = settings.map(Arc::new);
    get_settings_cache_clear();
}

/// `get_settings.cache_clear()`.
pub fn get_settings_cache_clear() {
    *CACHED.lock() = None;
}

/// The process settings (cached after the first successful load, like `functools.lru_cache`).
pub fn get_settings() -> Result<Arc<Settings>, SettingsError> {
    if let Some(installed) = INSTALLED.lock().clone() {
        return Ok(installed);
    }
    let mut cached = CACHED.lock();
    if let Some(settings) = cached.as_ref() {
        return Ok(settings.clone());
    }
    let dotenv = read_dotenv_file(Path::new(".env"), &process_environment());
    let settings = Arc::new(build_settings(&process_environment(), &dotenv)?);
    *cached = Some(settings.clone());
    Ok(settings)
}

/// The body of `get_settings()` for a given process environment and `.env` content.
pub fn build_settings(
    process_env: &HashMap<String, String>,
    dotenv: &HashMap<String, String>,
) -> Result<Settings, SettingsError> {
    let runtime_mode = process_env
        .get("BENTO_RUNTIME_MODE")
        .or_else(|| dotenv.get("BENTO_RUNTIME_MODE"))
        .cloned()
        .unwrap_or_else(|| "headless".to_string());
    // Desktop imports legacy files deliberately through the preview/apply contract.
    let environment: HashMap<String, String> = if runtime_mode == "desktop" {
        process_env.clone()
    } else {
        let mut merged = dotenv.clone();
        merged.extend(process_env.iter().map(|(key, value)| (key.clone(), value.clone())));
        merged
    };
    let mut bootstrap = Map::new();
    if let Some(value) = environment.get("DATA_DIR") {
        bootstrap.insert("data_dir".to_string(), Value::String(value.clone()));
    }
    bootstrap.insert("runtime_mode".to_string(), Value::String(runtime_mode));
    for (env_name, key) in [("HOST", "host"), ("API_PORT", "api_port"), ("WEB_PORT", "web_port")] {
        if let Some(value) = environment.get(env_name) {
            bootstrap.insert(key.to_string(), Value::String(value.clone()));
        }
    }
    let base = Settings::from_sources(&bootstrap, process_env)?;
    load_effective_settings_with(Some(base), Some(&environment), None, process_env)
}

/// `.env` values (python-dotenv syntax): `KEY=value` pairs with `export`, quotes, escapes in double quotes,
/// inline comments after unquoted values, and `${VAR}`/`${VAR:-default}` interpolation (file values over the
/// environment). Keys without `=` are dropped. A missing file is empty.
pub fn read_dotenv_file(path: &Path, environ: &HashMap<String, String>) -> HashMap<String, String> {
    match std::fs::read_to_string(path) {
        Ok(content) => parse_dotenv_values(&content, environ),
        Err(_) => HashMap::new(),
    }
}

/// The parser behind [`read_dotenv_file`].
pub fn parse_dotenv_values(content: &str, environ: &HashMap<String, String>) -> HashMap<String, String> {
    let characters: Vec<char> = content.chars().collect();
    let mut index = 0;
    let mut values: HashMap<String, String> = HashMap::new();
    let length = characters.len();
    let skip_line = |index: &mut usize| {
        while *index < length && characters[*index] != '\n' {
            *index += 1;
        }
        if *index < length {
            *index += 1;
        }
    };
    while index < length {
        // Leading whitespace and blank lines.
        while index < length && matches!(characters[index], ' ' | '\t' | '\r' | '\n') {
            index += 1;
        }
        if index >= length {
            break;
        }
        if characters[index] == '#' {
            skip_line(&mut index);
            continue;
        }
        let rest: String = characters[index..length.min(index + 7)].iter().collect();
        if rest == "export " {
            index += 7;
            while index < length && matches!(characters[index], ' ' | '\t') {
                index += 1;
            }
        }
        // Key (optionally quoted).
        let mut key = String::new();
        if index < length && matches!(characters[index], '\'' | '"') {
            let quote = characters[index];
            index += 1;
            while index < length && characters[index] != quote && characters[index] != '\n' {
                key.push(characters[index]);
                index += 1;
            }
            if index < length && characters[index] == quote {
                index += 1;
            }
        } else {
            while index < length && !matches!(characters[index], '=' | '\n' | '#') && !characters[index].is_whitespace()
            {
                key.push(characters[index]);
                index += 1;
            }
        }
        while index < length && matches!(characters[index], ' ' | '\t') {
            index += 1;
        }
        if index >= length || characters[index] != '=' {
            // No value: dropped.
            skip_line(&mut index);
            continue;
        }
        index += 1;
        while index < length && matches!(characters[index], ' ' | '\t') {
            index += 1;
        }
        let mut value = String::new();
        let mut interpolate = true;
        if index < length && characters[index] == '\'' {
            interpolate = false;
            index += 1;
            while index < length && characters[index] != '\'' {
                if characters[index] == '\\' && index + 1 < length && matches!(characters[index + 1], '\\' | '\'') {
                    value.push(characters[index + 1]);
                    index += 2;
                    continue;
                }
                value.push(characters[index]);
                index += 1;
            }
            index += 1;
            skip_line(&mut index);
        } else if index < length && characters[index] == '"' {
            index += 1;
            while index < length && characters[index] != '"' {
                if characters[index] == '\\' && index + 1 < length {
                    let escaped = characters[index + 1];
                    let decoded = match escaped {
                        'n' => Some('\n'),
                        't' => Some('\t'),
                        'r' => Some('\r'),
                        '\\' => Some('\\'),
                        '"' => Some('"'),
                        '\'' => Some('\''),
                        'a' => Some('\u{07}'),
                        'b' => Some('\u{08}'),
                        'f' => Some('\u{0c}'),
                        'v' => Some('\u{0b}'),
                        _ => None,
                    };
                    match decoded {
                        Some(character) => value.push(character),
                        None => {
                            value.push('\\');
                            value.push(escaped);
                        }
                    }
                    index += 2;
                    continue;
                }
                value.push(characters[index]);
                index += 1;
            }
            index += 1;
            skip_line(&mut index);
        } else {
            let mut raw = String::new();
            while index < length && characters[index] != '\n' {
                raw.push(characters[index]);
                index += 1;
            }
            // An inline comment starts at a `#` preceded by whitespace.
            let mut cut = raw.len();
            let bytes: Vec<char> = raw.chars().collect();
            let mut byte_offset = 0;
            for (position, character) in bytes.iter().enumerate() {
                if *character == '#' && position > 0 && bytes[position - 1].is_whitespace() {
                    cut = byte_offset;
                    break;
                }
                byte_offset += character.len_utf8();
            }
            value = raw[..cut].trim_end().to_string();
        }
        if key.is_empty() {
            continue;
        }
        if interpolate {
            value = interpolate_value(&value, &values, environ);
        }
        values.insert(key, value);
    }
    values
}

/// `${NAME}` and `${NAME:-default}`; file values win over the environment.
fn interpolate_value(value: &str, file_values: &HashMap<String, String>, environ: &HashMap<String, String>) -> String {
    let mut result = String::new();
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        result.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else {
            result.push_str(&rest[start..]);
            return result;
        };
        let expression = &after[..end];
        let (name, default) = match expression.split_once(":-") {
            Some((name, default)) => (name, default),
            None => (expression, ""),
        };
        let resolved = file_values
            .get(name)
            .or_else(|| environ.get(name))
            .cloned()
            .unwrap_or_else(|| default.to_string());
        result.push_str(&resolved);
        rest = &after[end + 1..];
    }
    result.push_str(rest);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use bento_domain::settings::SettingSource;
    use serde_json::json;

    fn environ(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn registry_covers_settings_model() {
        let registry: HashSet<String> = SETTINGS_REGISTRY
            .iter()
            .map(|definition| AsRef::<str>::as_ref(&definition.key).to_string())
            .collect();
        let fields: HashSet<String> = settings_field_names().into_iter().map(str::to_string).collect();
        assert_eq!(registry, fields);
    }

    #[test]
    fn shared_spaces_are_on_unless_the_environment_turns_them_off() {
        assert!(Settings::default().spaces_enabled);
        assert!(
            !SETTINGS_BY_KEY.contains_key(SPACES_ENABLED),
            "not part of the settings API"
        );
        let off = environ(&[(SPACES_ENABLED_ENV, "false")]);
        assert!(!Settings::from_sources(&Map::new(), &off).unwrap().spaces_enabled);

        let dir = tempfile::tempdir().unwrap();
        let base = Settings {
            data_dir: dir.path().display().to_string(),
            ..Settings::default()
        };
        let load = |base: &Settings, environment: &HashMap<String, String>| {
            load_effective_settings_with(Some(base.clone()), Some(environment), None, &HashMap::new())
                .unwrap()
                .spaces_enabled
        };
        assert!(load(&base, &HashMap::new()));
        assert!(
            !load(&base, &off),
            "from the merged environment (.env, the Android host)"
        );
        let disabled = Settings {
            spaces_enabled: false,
            ..base
        };
        assert!(!load(&disabled, &HashMap::new()), "the base keeps its value");
    }

    #[test]
    fn defaults_keep_their_values() {
        let settings = Settings::default();
        assert_eq!(settings.app_name, "Bento");
        assert_eq!(settings.storage_backend, "telegram");
        assert_eq!(settings.api_port, 8000);
        assert_eq!(settings.data_dir, "/app/data");
        assert_eq!(settings.cache_max_gb, 10.0);
        assert!(settings.backup_pause_on_battery);
        assert!(settings.video_playback_copies);
        assert_eq!(settings.telegram_api_hash, None);
        assert!(!settings.telegram_configured());
        assert!(settings.effective_snapshot().is_none());
    }

    #[test]
    fn environment_aliases_are_case_insensitive_and_validated() {
        let settings = Settings::from_sources(
            &Map::new(),
            &environ(&[
                ("bento_ocr_provider", "mock"),
                ("WORKER_CONCURRENCY", " 3 "),
                ("BENTO_BACKUP_WIFI_ONLY", "yes"),
            ]),
        )
        .unwrap();
        assert_eq!(settings.ocr_provider, "mock");
        assert_eq!(settings.worker_concurrency, 3);
        assert!(settings.backup_wifi_only);

        let error = Settings::from_sources(&Map::new(), &environ(&[("API_PORT", "70000")])).unwrap_err();
        assert!(matches!(error, SettingsError::Validation { .. }));
        assert!(Settings::from_sources(&Map::new(), &environ(&[("STORAGE_BACKEND", "s3")])).is_err());
        // Init keyword arguments win over the environment.
        let init = json!({"worker_concurrency": 2}).as_object().cloned().unwrap();
        assert_eq!(
            Settings::from_sources(&init, &environ(&[("WORKER_CONCURRENCY", "3")]))
                .unwrap()
                .worker_concurrency,
            2
        );
    }

    #[test]
    fn unknown_smart_search_model_falls_back() {
        let settings = Settings::from_sources(&Map::new(), &environ(&[("BENTO_SMART_SEARCH_MODEL", "nope")])).unwrap();
        assert_eq!(settings.smart_search_model, DEFAULT_SMART_SEARCH_MODEL_ID);
    }

    #[test]
    fn legacy_jina_provider_without_model_is_disabled() {
        let settings = Settings::from_sources(
            &Map::new(),
            &environ(&[("EMBEDDINGS_PROVIDER", "jina"), ("DATA_DIR", "/nonexistent-bento/data")]),
        )
        .unwrap();
        assert_eq!(settings.embeddings_provider, "disabled");
        assert_eq!(settings.custom_model_path, "");
    }

    #[test]
    fn fake_backend_is_rejected_in_production() {
        let error = Settings::from_sources(
            &Map::new(),
            &environ(&[("STORAGE_BACKEND", "fake"), ("ENVIRONMENT", "production")]),
        )
        .unwrap_err();
        assert!(error.to_string().contains("production"));
        assert!(Settings::from_sources(&Map::new(), &environ(&[("STORAGE_BACKEND", "fake")])).is_ok());
    }

    #[test]
    fn debug_never_prints_build_credentials() {
        let settings = Settings::from_sources(
            &Map::new(),
            &environ(&[("BENTO_TELEGRAM_API_HASH", "very-secret-hash")]),
        )
        .unwrap();
        assert_eq!(settings.telegram_api_hash.as_deref(), Some("very-secret-hash"));
        assert!(!format!("{settings:?}").contains("very-secret-hash"));
    }

    #[test]
    fn api_and_worker_settings_snapshots_resolve_identically() {
        let persisted = PersistedSettings {
            revision: 4,
            values: [
                ("worker_concurrency".to_string(), "2".to_string()),
                ("ocr_provider".to_string(), "\"mock\"".to_string()),
            ]
            .into_iter()
            .collect(),
            secret_references: Default::default(),
        };
        let environment = environ(&[("STORAGE_BACKEND", "local"), ("WORKER_CONCURRENCY", "3")]);
        let empty = HashMap::new();
        let load = || {
            load_effective_settings_with(
                Some(Settings::from_sources(&Map::new(), &empty).unwrap()),
                Some(&environment),
                Some(persisted.clone()),
                &empty,
            )
            .unwrap()
        };
        let api_settings = load();
        let worker_settings = load();
        assert_eq!(api_settings.model_dump(), worker_settings.model_dump());
        assert_eq!(api_settings.effective_snapshot(), worker_settings.effective_snapshot());
        let snapshot = api_settings.effective_snapshot().unwrap();
        assert_eq!(snapshot.revision, 4);
        assert_eq!(api_settings.worker_concurrency, 3);
        assert_eq!(api_settings.storage_backend, "local");
        assert_eq!(api_settings.ocr_provider, "mock");
        assert_eq!(
            snapshot.values.get("worker_concurrency").unwrap().source,
            SettingSource::Environment
        );
    }

    #[test]
    fn desktop_does_not_silently_read_legacy_dotenv() {
        let dotenv = parse_dotenv_values(
            "BENTO_RUNTIME_MODE=desktop\nSTORAGE_BACKEND=local\nBENTO_TELEGRAM_API_HASH=must-not-load",
            &HashMap::new(),
        );
        let process = environ(&[
            ("BENTO_RUNTIME_MODE", "desktop"),
            ("DATA_DIR", "/nonexistent-bento/data"),
        ]);
        let settings = build_settings(&process, &dotenv).unwrap();
        assert_eq!(settings.storage_backend, "telegram");
        assert_eq!(settings.telegram_api_hash, None);
        assert_eq!(settings.data_dir, "/nonexistent-bento/data");
    }

    #[test]
    fn headless_reads_dotenv_under_the_environment() {
        let dotenv = parse_dotenv_values("STORAGE_BACKEND=local\nWORKER_CONCURRENCY=4\n", &HashMap::new());
        let process = environ(&[("WORKER_CONCURRENCY", "2"), ("DATA_DIR", "/nonexistent-bento/data")]);
        let settings = build_settings(&process, &dotenv).unwrap();
        assert_eq!(settings.storage_backend, "local");
        assert_eq!(settings.worker_concurrency, 2);
    }

    #[test]
    fn desktop_build_config_reaches_relay_and_site() {
        let process = environ(&[
            ("BENTO_RUNTIME_MODE", "desktop"),
            ("DATA_DIR", "/nonexistent-bento/data"),
            ("BENTO_RELAY_URL", "wss://relay.bento.example"),
            ("BENTO_PUBLIC_SITE_URL", "https://bento.example"),
        ]);
        let settings = build_settings(&process, &HashMap::new()).unwrap();
        assert_eq!(settings.relay_url, "wss://relay.bento.example");
        assert_eq!(settings.public_site_url, "https://bento.example");
        assert!(setting_locked(&settings, "relay_url"));
    }

    #[test]
    fn desktop_without_build_config_keeps_relay_unset() {
        let process = environ(&[
            ("BENTO_RUNTIME_MODE", "desktop"),
            ("DATA_DIR", "/nonexistent-bento/data"),
        ]);
        assert_eq!(build_settings(&process, &HashMap::new()).unwrap().relay_url, "");
    }

    #[test]
    fn persisted_settings_round_trip_through_sqlite() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("bento.sqlite3");
        assert_eq!(load_persisted_settings(&path), PersistedSettings::default());
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 CREATE TABLE settings_meta (id INTEGER PRIMARY KEY, revision INTEGER NOT NULL);
                 CREATE TABLE setting_secret_references (key TEXT PRIMARY KEY, reference TEXT, configured INTEGER);
                 INSERT INTO settings VALUES ('index_peer_assets', 'false');
                 INSERT INTO settings_meta VALUES (1, 7);
                 INSERT INTO setting_secret_references VALUES ('telegram_api_hash', 'secure:abcdefgh', 1);",
            )
            .unwrap();
        drop(connection);
        let loaded = load_persisted_settings(&path);
        assert_eq!(loaded.revision, 7);
        assert_eq!(
            loaded.values.get("index_peer_assets").map(String::as_str),
            Some("false")
        );
        assert!(loaded.secret_references.get("telegram_api_hash").unwrap().configured);
        assert_eq!(
            load_persisted_setting(&path, "index_peer_assets").as_deref(),
            Some("false")
        );
        assert_eq!(load_persisted_setting(&path, "missing"), None);
    }

    #[test]
    fn live_index_peer_assets_follows_the_saved_row() {
        let directory = tempfile::tempdir().unwrap();
        let data_dir = directory.path().join("data");
        std::fs::create_dir_all(data_dir.join("db")).unwrap();
        let init = json!({"data_dir": data_dir.to_string_lossy()})
            .as_object()
            .cloned()
            .unwrap();
        let settings = Settings::from_sources(&init, &HashMap::new()).unwrap();
        let live = live_index_peer_assets(&settings);
        assert!(live());
        let connection = Connection::open(settings_database_path(&settings)).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 INSERT INTO settings VALUES ('index_peer_assets', 'false');",
            )
            .unwrap();
        assert!(!live());
        let android = Settings::from_sources(
            &json!({"data_dir": data_dir.to_string_lossy(), "platform": "android"})
                .as_object()
                .cloned()
                .unwrap(),
            &HashMap::new(),
        )
        .unwrap();
        assert!(!live_index_peer_assets(&android)());
    }

    #[test]
    fn video_playback_copies_reads_the_environment_and_the_saved_row() {
        let off = Settings::from_sources(&Map::new(), &environ(&[("BENTO_VIDEO_PLAYBACK_COPIES", "false")])).unwrap();
        assert!(!off.video_playback_copies);
        let directory = tempfile::tempdir().unwrap();
        let data_dir = directory.path().join("data");
        std::fs::create_dir_all(data_dir.join("db")).unwrap();
        let init = json!({"data_dir": data_dir.to_string_lossy()})
            .as_object()
            .cloned()
            .unwrap();
        let settings = Settings::from_sources(&init, &HashMap::new()).unwrap();
        let live = live_video_playback_copies(&settings);
        assert!(live());
        Connection::open(settings_database_path(&settings))
            .unwrap()
            .execute_batch(
                "CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 INSERT INTO settings VALUES ('video_playback_copies', 'false');",
            )
            .unwrap();
        assert!(!live());
    }

    #[test]
    fn setting_values_serialize_like_json_dumps() {
        assert_eq!(
            serialize_setting_value("data_dir", &json!("/srv/ñ")).unwrap(),
            "\"/srv/ñ\""
        );
        assert!(serialize_setting_value("nope", &json!(1)).is_err());
        assert_eq!(deserialize_setting_value("worker_concurrency", "2").unwrap(), json!(2));
        assert_eq!(
            deserialize_setting_value("data_dir", "/plain").unwrap(),
            json!("/plain")
        );
    }

    #[test]
    fn dotenv_values_follow_dotenv_rules() {
        let env = environ(&[("HOME_DIR", "/home/x")]);
        let parsed = parse_dotenv_values(
            "# comment\nexport A=1\nB=\"line\\nnext\" \nC='lit ${A}'\nD=${A}/x # trailing\nE=${MISSING:-dflt}\nF=${HOME_DIR}\nNOVALUE\n",
            &env,
        );
        assert_eq!(parsed.get("A").map(String::as_str), Some("1"));
        assert_eq!(parsed.get("B").map(String::as_str), Some("line\nnext"));
        assert_eq!(parsed.get("C").map(String::as_str), Some("lit ${A}"));
        assert_eq!(parsed.get("D").map(String::as_str), Some("1/x"));
        assert_eq!(parsed.get("E").map(String::as_str), Some("dflt"));
        assert_eq!(parsed.get("F").map(String::as_str), Some("/home/x"));
        assert!(!parsed.contains_key("NOVALUE"));
    }

    #[test]
    fn fake_telegram_directory_defaults_under_data_dir() {
        let settings = Settings::from_sources(
            &json!({"data_dir": "/srv/bento"}).as_object().cloned().unwrap(),
            &HashMap::new(),
        )
        .unwrap();
        assert_eq!(
            fake_telegram_directory(&settings),
            PathBuf::from("/srv/bento/fake-telegram")
        );
        assert_eq!(
            settings_database_path(&settings),
            PathBuf::from("/srv/bento/db/bento.sqlite3")
        );
    }
}

#[cfg(test)]
#[path = "settings_contracts_tests.rs"]
mod contracts_tests;

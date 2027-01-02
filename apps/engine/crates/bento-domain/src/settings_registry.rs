use std::collections::{BTreeMap, HashMap, HashSet};

use once_cell::sync::Lazy;
use serde_json::Value;

use crate::settings::{
    SettingApplyMode as Apply, SettingAvailability as Availability, SettingDefinition, SettingValueType as Type,
};
use crate::smart_search::{EMBEDDINGS_PROVIDER_CHOICES, Pooling, default_embedding_threads};

/// Optional arguments of `field`.
struct FieldOptions {
    apply: Apply,
    availability: Availability,
    secret: bool,
    editable: bool,
    choices: Vec<String>,
    minimum: Option<f64>,
    maximum: Option<f64>,
    probe: Option<&'static str>,
    advanced: bool,
}

impl Default for FieldOptions {
    fn default() -> Self {
        Self {
            apply: Apply::Live,
            availability: Availability::Both,
            secret: false,
            editable: true,
            choices: Vec::new(),
            minimum: None,
            maximum: None,
            probe: None,
            advanced: false,
        }
    }
}

fn field(
    key: &str,
    aliases: &[&str],
    group: &str,
    value_type: Type,
    default: Value,
    options: FieldOptions,
) -> SettingDefinition {
    SettingDefinition {
        key: key.to_string(),
        env_aliases: aliases.iter().map(|alias| alias.to_string()).collect(),
        group: group.to_string(),
        label_key: format!("settings.{key}.label"),
        help_key: format!("settings.{key}.help"),
        value_type,
        default,
        apply_mode: options.apply,
        availability: options.availability,
        secret: options.secret,
        editable: options.editable,
        choices: options.choices,
        minimum: options.minimum,
        maximum: options.maximum,
        probe: options.probe.map(str::to_string),
        advanced: options.advanced,
    }
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

pub const PLATFORMS: &[&str] = &["auto", "android", "ios"];

/// Whether `platform` is a phone that embeds the engine in its app process (`android` or `ios`): the same host
/// bridges, platform defaults and limits apply to both (`architecture/ios-runtime.md`).
pub fn is_phone(platform: &str) -> bool {
    matches!(platform, "android" | "ios")
}

/// Mirror of `infrastructure/models/manifest.json` (model id -> Matryoshka dims), recommended model first. The
/// domain does no IO, so the manifest is not read here; a test keeps this table equal to the canonical manifest.
/// Validation prefers a `ModelCatalogPort` when one is wired.
pub const MANAGED_MODEL_DIMS_TABLE: &[(&str, &[i64])] = &[
    ("embeddinggemma-2-q8_0", &[768, 512, 256, 128]),
    ("qwen3-embedding-0.6b-q8_0", &[1024, 768, 512, 256]),
];
pub static MANAGED_MODEL_DIMS: Lazy<HashMap<&'static str, &'static [i64]>> =
    Lazy::new(|| MANAGED_MODEL_DIMS_TABLE.iter().copied().collect());
pub const SMART_SEARCH_MODEL_IDS: &[&str] = &["embeddinggemma-2-q8_0", "qwen3-embedding-0.6b-q8_0"];
pub const DEFAULT_SMART_SEARCH_MODEL_ID: &str = SMART_SEARCH_MODEL_IDS[0];
/// D9 (2026-11-27): EmbeddingGemma 2 at its native 768 dims.
pub const DEFAULT_EMBEDDING_DIMENSIONS: i64 = 768;
/// Where Stage <= 23 builds looked for the Jina GGUF; read only to map a leftover `jina` provider value.
pub const LEGACY_CUSTOM_MODEL_PATH: &str = "./data/models/jina-v5-omni-nano.gguf";
/// `auto` leaves pooling to the GGUF metadata (no `--pooling` flag).
pub static CUSTOM_POOLING_CHOICES: Lazy<Vec<String>> = Lazy::new(|| {
    std::iter::once("auto".to_string())
        .chain(Pooling::ALL.iter().map(|pooling| pooling.as_str().to_string()))
        .collect()
});
/// Providers offered on Android. `managed` searches by meaning with the query model in process; the documents'
/// vectors come from a desktop (`docs/design/smart-search.md` §Android, which replaced D6 on 2026-12-30).
pub const ANDROID_EMBEDDINGS_PROVIDERS: &[&str] = &["disabled", "managed", "custom", "mock"];

/// Providers offered per platform.
pub fn platform_embeddings_providers(platform: &str) -> Option<&'static [&'static str]> {
    match platform {
        "auto" => Some(EMBEDDINGS_PROVIDER_CHOICES),
        "android" | "ios" => Some(ANDROID_EMBEDDINGS_PROVIDERS),
        _ => None,
    }
}

/// Defaults that differ by host platform; everything else uses the registry default.
pub static PLATFORM_DEFAULTS: Lazy<HashMap<&'static str, BTreeMap<&'static str, Value>>> = Lazy::new(|| {
    // `mlkit` names the host's on-device OCR bridge: ML Kit on Android, Vision on iOS.
    let phone = BTreeMap::from([
        ("backup_wifi_only", Value::from(true)),
        ("ocr_requires_charging", Value::from(true)),
        ("ocr_provider", Value::from("mlkit")),
        ("embeddings_provider", Value::from("disabled")),
        ("index_peer_assets", Value::from(false)),
        ("cache_max_gb", Value::from(2)),
    ]);
    HashMap::from([("android", phone.clone()), ("ios", phone)])
});

fn logical_cpus() -> i64 {
    std::thread::available_parallelism().map_or(1, |count| count.get() as i64)
}

pub static SETTINGS_REGISTRY: Lazy<Vec<SettingDefinition>> = Lazy::new(build_registry);

fn build_registry() -> Vec<SettingDefinition> {
    let o = FieldOptions::default;
    let fixed = || FieldOptions { editable: false, ..o() };
    let services = || FieldOptions {
        apply: Apply::RestartServices,
        ..o()
    };
    let advanced_ai = || FieldOptions {
        apply: Apply::RestartServices,
        advanced: true,
        ..o()
    };
    let range = |minimum: f64, maximum: f64| (Some(minimum), Some(maximum));
    vec![
        field(
            "app_name",
            &["APP_NAME"],
            "advanced",
            Type::String,
            Value::from("Bento"),
            fixed(),
        ),
        field(
            "app_version",
            &["APP_VERSION"],
            "advanced",
            Type::String,
            Value::from(crate::APP_VERSION),
            fixed(),
        ),
        field(
            "environment",
            &["ENVIRONMENT"],
            "advanced",
            Type::String,
            Value::from("local"),
            fixed(),
        ),
        field(
            "runtime_mode",
            &["BENTO_RUNTIME_MODE"],
            "advanced",
            Type::Choice,
            Value::from("headless"),
            FieldOptions {
                choices: strings(&["headless", "desktop"]),
                ..fixed()
            },
        ),
        // Host platform; `android` is set by the embedded engine and selects the platform defaults.
        field(
            "platform",
            &["BENTO_PLATFORM"],
            "advanced",
            Type::Choice,
            Value::from("auto"),
            FieldOptions {
                choices: strings(PLATFORMS),
                ..fixed()
            },
        ),
        field(
            "device_name",
            &["BENTO_DEVICE_NAME"],
            "advanced",
            Type::String,
            Value::from(""),
            fixed(),
        ),
        // Telegram-first: without an account or vault the library simply stays local; `local` is the explicit opt-out.
        field(
            "storage_backend",
            &["STORAGE_BACKEND"],
            "storage",
            Type::Choice,
            Value::from("telegram"),
            FieldOptions {
                choices: strings(&["local", "telegram", "fake"]),
                probe: Some("storage"),
                ..services()
            },
        ),
        field(
            "host",
            &["HOST"],
            "advanced",
            Type::String,
            Value::from("127.0.0.1"),
            FieldOptions {
                availability: Availability::Headless,
                ..fixed()
            },
        ),
        {
            let (minimum, maximum) = range(1.0, 65535.0);
            field(
                "api_port",
                &["API_PORT"],
                "advanced",
                Type::Integer,
                Value::from(8000),
                FieldOptions {
                    availability: Availability::Headless,
                    minimum,
                    maximum,
                    ..fixed()
                },
            )
        },
        {
            let (minimum, maximum) = range(1.0, 65535.0);
            field(
                "web_port",
                &["WEB_PORT"],
                "advanced",
                Type::Integer,
                Value::from(5173),
                FieldOptions {
                    availability: Availability::Headless,
                    minimum,
                    maximum,
                    ..fixed()
                },
            )
        },
        {
            let (minimum, maximum) = range(1.0, 8.0);
            field(
                "worker_concurrency",
                &["WORKER_CONCURRENCY"],
                "performance",
                Type::Integer,
                Value::from(1),
                FieldOptions {
                    apply: Apply::RestartWorker,
                    minimum,
                    maximum,
                    ..o()
                },
            )
        },
        field(
            "data_dir",
            &["DATA_DIR"],
            "storage",
            Type::Path,
            Value::from("/app/data"),
            FieldOptions {
                apply: Apply::RestartApp,
                probe: Some("writable_directory"),
                ..o()
            },
        ),
        field(
            "ocr_provider",
            &["OCR_PROVIDER", "BENTO_OCR_PROVIDER"],
            "ai",
            Type::Choice,
            Value::from("disabled"),
            FieldOptions {
                apply: Apply::RestartWorker,
                choices: strings(&["disabled", "mock", "rapidocr", "mlkit"]),
                ..o()
            },
        ),
        // `managed` is written by the smart search activation flow (`/api/smart-search/activate`), not by the form.
        field(
            "embeddings_provider",
            &["EMBEDDINGS_PROVIDER", "BENTO_EMBEDDING_PROVIDER"],
            "ai",
            Type::Choice,
            Value::from("disabled"),
            FieldOptions {
                choices: strings(EMBEDDINGS_PROVIDER_CHOICES),
                ..services()
            },
        ),
        field(
            "smart_search_model",
            &["BENTO_SMART_SEARCH_MODEL"],
            "ai",
            Type::Choice,
            Value::from(DEFAULT_SMART_SEARCH_MODEL_ID),
            FieldOptions {
                choices: strings(SMART_SEARCH_MODEL_IDS),
                ..services()
            },
        ),
        // Advanced (`ADVANCED_SETTINGS`): a person's own GGUF (`custom`) and the llama.cpp runtime.
        field(
            "custom_model_path",
            &[
                "BENTO_CUSTOM_MODEL_PATH",
                "JINA_MODEL_PATH",
                "BENTO_EMBEDDING_MODEL_PATH",
            ],
            "ai",
            Type::Path,
            Value::from(""),
            FieldOptions {
                probe: Some("model_file"),
                ..advanced_ai()
            },
        ),
        field(
            "custom_mmproj_path",
            &["BENTO_CUSTOM_MMPROJ_PATH"],
            "ai",
            Type::Path,
            Value::from(""),
            FieldOptions {
                probe: Some("model_file"),
                ..advanced_ai()
            },
        ),
        field(
            "custom_query_prefix",
            &["BENTO_CUSTOM_QUERY_PREFIX"],
            "ai",
            Type::String,
            Value::from(""),
            advanced_ai(),
        ),
        field(
            "custom_document_prefix",
            &["BENTO_CUSTOM_DOCUMENT_PREFIX"],
            "ai",
            Type::String,
            Value::from(""),
            advanced_ai(),
        ),
        field(
            "custom_pooling",
            &["BENTO_CUSTOM_POOLING"],
            "ai",
            Type::Choice,
            Value::from("auto"),
            FieldOptions {
                choices: CUSTOM_POOLING_CHOICES.clone(),
                ..advanced_ai()
            },
        ),
        {
            let (minimum, maximum) = range(1.0, 65536.0);
            field(
                "embedding_dimensions",
                &["BENTO_EMBEDDING_DIMENSIONS"],
                "ai",
                Type::Integer,
                Value::from(DEFAULT_EMBEDDING_DIMENSIONS),
                FieldOptions {
                    minimum,
                    maximum,
                    ..advanced_ai()
                },
            )
        },
        field(
            "llama_server_path",
            &["BENTO_LLAMA_SERVER_BINARY"],
            "ai",
            Type::Path,
            Value::from(""),
            advanced_ai(),
        ),
        // An external OpenAI-compatible server; when set, Bento spawns no llama-server of its own.
        field(
            "embedding_server_url",
            &["BENTO_EMBEDDING_SERVER_URL"],
            "ai",
            Type::String,
            Value::from(""),
            advanced_ai(),
        ),
        {
            let (minimum, maximum) = range(1.0, 64.0);
            field(
                "embedding_threads",
                &["BENTO_EMBEDDING_THREADS"],
                "ai",
                Type::Integer,
                Value::from(default_embedding_threads(logical_cpus())),
                FieldOptions {
                    minimum,
                    maximum,
                    ..advanced_ai()
                },
            )
        },
        // Build configuration (Bento's own Telegram application), read from the environment only.
        field(
            "telegram_api_id",
            &["BENTO_TELEGRAM_API_ID"],
            "telegram",
            Type::Secret,
            Value::Null,
            FieldOptions {
                secret: true,
                editable: false,
                ..services()
            },
        ),
        field(
            "telegram_api_hash",
            &["BENTO_TELEGRAM_API_HASH"],
            "telegram",
            Type::Secret,
            Value::Null,
            FieldOptions {
                secret: true,
                editable: false,
                ..services()
            },
        ),
        {
            let (minimum, maximum) = range(1.0, 4.0);
            field(
                "telegram_parallel_transfers",
                &["BENTO_TELEGRAM_PARALLEL_TRANSFERS"],
                "performance",
                Type::Integer,
                Value::from(3),
                FieldOptions {
                    minimum,
                    maximum,
                    ..services()
                },
            )
        },
        {
            let (minimum, maximum) = range(64.0, 1950.0);
            field(
                "telegram_part_size_mb",
                &["BENTO_TELEGRAM_PART_SIZE_MB"],
                "advanced",
                Type::Integer,
                Value::from(512),
                FieldOptions {
                    minimum,
                    maximum,
                    ..services()
                },
            )
        },
        field(
            "relay_url",
            &["BENTO_RELAY_URL"],
            "advanced",
            Type::String,
            Value::from(""),
            services(),
        ),
        field(
            "public_site_url",
            &["BENTO_PUBLIC_SITE_URL"],
            "advanced",
            Type::String,
            Value::from(""),
            services(),
        ),
        {
            let (minimum, maximum) = range(0.0, 720.0);
            field(
                "inbox_keep_hours",
                &["BENTO_INBOX_KEEP_HOURS"],
                "telegram",
                Type::Integer,
                Value::from(24),
                FieldOptions {
                    apply: Apply::RestartWorker,
                    minimum,
                    maximum,
                    ..o()
                },
            )
        },
        {
            let (minimum, maximum) = range(1.0, 365.0);
            field(
                "trash_retention_days",
                &["BENTO_TRASH_RETENTION_DAYS"],
                "storage",
                Type::Integer,
                Value::from(30),
                FieldOptions {
                    apply: Apply::RestartWorker,
                    minimum,
                    maximum,
                    ..o()
                },
            )
        },
        {
            let (minimum, maximum) = range(1.0, 2048.0);
            field(
                "cache_max_gb",
                &["BENTO_CACHE_MAX_GB"],
                "storage",
                Type::Number,
                Value::from(10),
                FieldOptions {
                    minimum,
                    maximum,
                    ..services()
                },
            )
        },
        field(
            "backup_pause_on_battery",
            &["BENTO_BACKUP_PAUSE_ON_BATTERY"],
            "backup",
            Type::Boolean,
            Value::from(true),
            o(),
        ),
        {
            let (minimum, maximum) = range(0.0, 1_000_000.0);
            field(
                "backup_bandwidth_limit_kbps",
                &["BENTO_BACKUP_BANDWIDTH_LIMIT_KBPS"],
                "backup",
                Type::Integer,
                Value::from(0),
                FieldOptions {
                    minimum,
                    maximum,
                    ..o()
                },
            )
        },
        // Device-condition policy (`api/android-endpoints.md` §2). Permissive everywhere but Android.
        field(
            "backup_wifi_only",
            &["BENTO_BACKUP_WIFI_ONLY"],
            "backup",
            Type::Boolean,
            Value::from(false),
            o(),
        ),
        field(
            "backup_videos_on_metered",
            &["BENTO_BACKUP_VIDEOS_ON_METERED"],
            "backup",
            Type::Boolean,
            Value::from(false),
            o(),
        ),
        field(
            "backup_only_charging",
            &["BENTO_BACKUP_ONLY_CHARGING"],
            "backup",
            Type::Boolean,
            Value::from(false),
            o(),
        ),
        // Lighter 720p copies of large videos for streaming on other devices (`video-playback-copies.md`).
        field(
            "video_playback_copies",
            &["BENTO_VIDEO_PLAYBACK_COPIES"],
            "backup",
            Type::Boolean,
            Value::from(true),
            o(),
        ),
        field(
            "ocr_requires_charging",
            &["BENTO_OCR_REQUIRES_CHARGING"],
            "ai",
            Type::Boolean,
            Value::from(false),
            o(),
        ),
        field(
            "index_peer_assets",
            &["BENTO_INDEX_PEER_ASSETS"],
            "ai",
            Type::Boolean,
            Value::from(true),
            o(),
        ),
        field(
            "fake_telegram_dir",
            &["BENTO_FAKE_TELEGRAM_DIR"],
            "advanced",
            Type::Path,
            Value::from(""),
            services(),
        ),
        // Debug only: a `fake-telegram-serve` URL shared by emulator and host processes (never in production).
        field(
            "fake_telegram_url",
            &["BENTO_FAKE_TELEGRAM_URL"],
            "advanced",
            Type::String,
            Value::from(""),
            FieldOptions {
                editable: false,
                ..services()
            },
        ),
    ]
}

pub static SETTINGS_BY_KEY: Lazy<HashMap<String, &'static SettingDefinition>> =
    Lazy::new(|| SETTINGS_REGISTRY.iter().map(|item| (item.key.clone(), item)).collect());
pub static SETTINGS_BY_ALIAS: Lazy<HashMap<String, &'static SettingDefinition>> = Lazy::new(|| {
    SETTINGS_REGISTRY
        .iter()
        .flat_map(|item| item.env_aliases.iter().map(move |alias| (alias.clone(), item)))
        .collect()
});

/// Shown only under the "Advanced" disclosure of their group (`ai`); set with `advanced` in the registry.
pub static ADVANCED_SETTINGS: Lazy<HashSet<String>> = Lazy::new(|| {
    SETTINGS_REGISTRY
        .iter()
        .filter(|item| item.advanced)
        .map(|item| item.key.clone())
        .collect()
});

pub fn is_advanced(key: &str) -> bool {
    SETTINGS_BY_KEY.get(key).is_some_and(|definition| definition.advanced)
}

pub fn embeddings_provider_choices(platform: &str) -> &'static [&'static str] {
    platform_embeddings_providers(platform).unwrap_or(EMBEDDINGS_PROVIDER_CHOICES)
}

/// Managed models offered on `platform` (none where `managed` is not offered). A phone searches the vectors a
/// desktop made, so it only gets the default model, the one desktops use unless someone changed it.
pub fn smart_search_model_choices(platform: &str) -> &'static [&'static str] {
    if is_phone(platform) {
        &SMART_SEARCH_MODEL_IDS[..1]
    } else if embeddings_provider_choices(platform).contains(&"managed") {
        SMART_SEARCH_MODEL_IDS
    } else {
        &[]
    }
}

/// `smart_search_model` stays hidden unless the platform is offered more than one managed model.
/// `index_peer_assets` stays hidden on Android (phones never index peers' libraries).
pub fn is_hidden(key: &str, platform: &str) -> bool {
    match key {
        "smart_search_model" => smart_search_model_choices(platform).len() <= 1,
        "index_peer_assets" => is_phone(platform),
        _ => false,
    }
}

/// The choices `key` offers on `platform` (the registry's, except the two smart search fields). Empty for an
/// unknown key .
pub fn choices_for(key: &str, platform: &str) -> Vec<String> {
    match key {
        "embeddings_provider" => strings(embeddings_provider_choices(platform)),
        "smart_search_model" => strings(smart_search_model_choices(platform)),
        _ => SETTINGS_BY_KEY
            .get(key)
            .map(|definition| definition.choices.clone())
            .unwrap_or_default(),
    }
}

static NULL: Value = Value::Null;

/// The default of `key` on `platform` (the registry default unless `PLATFORM_DEFAULTS` overrides it). `Null` for
/// an unknown key .
pub fn platform_default(key: &str, platform: &str) -> &'static Value {
    if let Some(value) = PLATFORM_DEFAULTS.get(platform).and_then(|overrides| overrides.get(key)) {
        return value;
    }
    SETTINGS_BY_KEY.get(key).map_or(&NULL, |definition| &definition.default)
}

/// The registry invariants (call this once at startup and in tests).
pub fn validate_registry() -> Result<(), String> {
    let keys: Vec<&str> = SETTINGS_REGISTRY.iter().map(|item| item.key.as_str()).collect();
    let aliases: Vec<&str> = SETTINGS_REGISTRY
        .iter()
        .flat_map(|item| item.env_aliases.iter().map(String::as_str))
        .collect();
    if keys.iter().collect::<HashSet<_>>().len() != keys.len() {
        return Err("Duplicate settings registry keys".into());
    }
    if aliases.iter().collect::<HashSet<_>>().len() != aliases.len() {
        return Err("Duplicate settings environment aliases".into());
    }
    if SETTINGS_REGISTRY
        .iter()
        .any(|item| item.secret != (item.value_type == Type::Secret))
    {
        return Err("Secret registry fields must use the secret value type".into());
    }
    let mut misplaced: Vec<&String> = ADVANCED_SETTINGS
        .iter()
        .filter(|key| {
            SETTINGS_BY_KEY
                .get(key.as_str())
                .is_some_and(|definition| definition.group != "ai")
        })
        .collect();
    if !misplaced.is_empty() {
        misplaced.sort();
        return Err(format!("Invalid advanced settings: {misplaced:?}"));
    }
    if PLATFORMS
        .iter()
        .any(|platform| platform_embeddings_providers(platform).is_none())
    {
        return Err("Every platform needs its embeddings provider choices".into());
    }
    for (platform, overrides) in PLATFORM_DEFAULTS.iter() {
        let mut unknown: Vec<&&str> = overrides.keys().filter(|key| !keys.contains(*key)).collect();
        if !PLATFORMS.contains(platform) || !unknown.is_empty() {
            unknown.sort();
            return Err(format!("Invalid platform defaults for {platform}: {unknown:?}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smart_search::parse_manifest;

    #[test]
    fn the_registry_is_valid() {
        assert_eq!(validate_registry(), Ok(()));
        assert_eq!(ANDROID_EMBEDDINGS_PROVIDERS, EMBEDDINGS_PROVIDER_CHOICES);
    }

    #[test]
    fn new_registry_entries_keep_their_shape() {
        let cases: &[(&str, &str, Type, Value, Option<f64>, Option<f64>)] = &[
            (
                "telegram_parallel_transfers",
                "performance",
                Type::Integer,
                Value::from(3),
                Some(1.0),
                Some(4.0),
            ),
            (
                "telegram_part_size_mb",
                "advanced",
                Type::Integer,
                Value::from(512),
                Some(64.0),
                Some(1950.0),
            ),
            ("relay_url", "advanced", Type::String, Value::from(""), None, None),
            ("public_site_url", "advanced", Type::String, Value::from(""), None, None),
            (
                "inbox_keep_hours",
                "telegram",
                Type::Integer,
                Value::from(24),
                Some(0.0),
                Some(720.0),
            ),
            (
                "trash_retention_days",
                "storage",
                Type::Integer,
                Value::from(30),
                Some(1.0),
                Some(365.0),
            ),
            (
                "cache_max_gb",
                "storage",
                Type::Number,
                Value::from(10),
                Some(1.0),
                Some(2048.0),
            ),
            (
                "backup_pause_on_battery",
                "backup",
                Type::Boolean,
                Value::from(true),
                None,
                None,
            ),
            (
                "backup_bandwidth_limit_kbps",
                "backup",
                Type::Integer,
                Value::from(0),
                Some(0.0),
                Some(1_000_000.0),
            ),
            ("fake_telegram_dir", "advanced", Type::Path, Value::from(""), None, None),
            (
                "video_playback_copies",
                "backup",
                Type::Boolean,
                Value::from(true),
                None,
                None,
            ),
        ];
        for (key, group, value_type, default, minimum, maximum) in cases {
            let definition = SETTINGS_BY_KEY[*key];
            assert_eq!(
                (definition.group.as_str(), definition.value_type),
                (*group, *value_type)
            );
            assert_eq!(&definition.default, default);
            assert_eq!((definition.minimum, definition.maximum), (*minimum, *maximum));
            assert_eq!(definition.label_key, format!("settings.{key}.label"));
            assert_eq!(definition.help_key, format!("settings.{key}.help"));
            assert!(!definition.secret && definition.editable);
        }
        for (alias, key) in [
            ("BENTO_RELAY_URL", "relay_url"),
            ("BENTO_PUBLIC_SITE_URL", "public_site_url"),
            ("BENTO_FAKE_TELEGRAM_DIR", "fake_telegram_dir"),
            ("BENTO_VIDEO_PLAYBACK_COPIES", "video_playback_copies"),
            ("STORAGE_BACKEND", "storage_backend"),
            ("JINA_MODEL_PATH", "custom_model_path"),
            ("BENTO_EMBEDDING_MODEL_PATH", "custom_model_path"),
        ] {
            assert_eq!(SETTINGS_BY_ALIAS[alias].key, key);
        }
        assert_eq!(
            SETTINGS_BY_KEY["storage_backend"].choices,
            strings(&["local", "telegram", "fake"])
        );
    }

    #[test]
    fn smart_search_choices_and_defaults() {
        let definition = SETTINGS_BY_KEY["embeddings_provider"];
        assert_eq!(definition.choices, strings(&["disabled", "managed", "custom", "mock"]));
        assert_eq!(definition.default, Value::from("disabled"));
        assert!(!SETTINGS_BY_KEY.contains_key("jina_model_path"));
        assert_eq!(
            SETTINGS_BY_KEY["custom_pooling"].choices,
            strings(&["auto", "mean", "last", "cls"])
        );
        let threads = SETTINGS_BY_KEY["embedding_threads"];
        let default = threads.default.as_i64().unwrap();
        assert!((1..=4).contains(&default));
        assert_eq!((threads.minimum, threads.maximum), (Some(1.0), Some(64.0)));
        for key in [
            "smart_search_model",
            "custom_model_path",
            "embedding_dimensions",
            "embedding_server_url",
        ] {
            let definition = SETTINGS_BY_KEY[key];
            assert_eq!(definition.group, "ai");
            assert_eq!(definition.apply_mode, Apply::RestartServices);
        }
    }

    #[test]
    fn model_ids_mirror_the_canonical_manifest() {
        let data: Value = serde_json::from_str(crate::smart_search::tests_support::MANIFEST_V1).unwrap();
        let (specs, default_id) = parse_manifest(data.as_object().unwrap()).unwrap();
        assert_eq!(
            specs.iter().map(|spec| spec.model_id.as_str()).collect::<Vec<_>>(),
            SMART_SEARCH_MODEL_IDS
        );
        assert_eq!(default_id, DEFAULT_SMART_SEARCH_MODEL_ID);
        for spec in &specs {
            assert_eq!(
                MANAGED_MODEL_DIMS[spec.model_id.as_str()],
                spec.matryoshka_dims.as_slice()
            );
        }
        assert_eq!(SETTINGS_BY_KEY["smart_search_model"].default, Value::from(default_id));
    }

    #[test]
    fn advanced_and_hidden_flags() {
        assert!(
            ADVANCED_SETTINGS
                .iter()
                .all(|key| SETTINGS_BY_KEY[key.as_str()].group == "ai")
        );
        assert!(is_advanced("custom_model_path") && is_advanced("embedding_threads"));
        assert!(
            !["embeddings_provider", "smart_search_model", "ocr_provider"]
                .iter()
                .any(|key| is_advanced(key))
        );
        assert!(!is_hidden("smart_search_model", "auto"));
        assert!(is_hidden("smart_search_model", "android"));
        assert_eq!(smart_search_model_choices("android"), &[DEFAULT_SMART_SEARCH_MODEL_ID]);
        assert!(
            SETTINGS_BY_KEY
                .keys()
                .filter(|key| *key != "smart_search_model")
                .all(|key| !is_hidden(key, "auto"))
        );
        assert!(is_hidden("index_peer_assets", "android"));
        assert_eq!(platform_default("ocr_provider", "android"), &Value::from("mlkit"));
        assert_eq!(platform_default("ocr_provider", "auto"), &Value::from("disabled"));
        assert_eq!(
            choices_for("embeddings_provider", "android"),
            strings(ANDROID_EMBEDDINGS_PROVIDERS)
        );
    }
}

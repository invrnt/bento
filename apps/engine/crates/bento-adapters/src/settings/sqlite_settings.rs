//! Port of `bento/adapters/settings/sqlite_settings.py`: versioned settings in the catalog.

use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Arc;

use async_trait::async_trait;
use rusqlite::types::Value;
use serde_json::Value as JsonValue;

use bento_domain::errors::DomainError;
use bento_domain::indexing::IndexProviderState;
use bento_domain::settings::{PersistedSettings, PublicSettings, SecretReferenceMutation, WorkerStatus};
use bento_domain::settings_registry::SETTINGS_BY_KEY;
use bento_domain::storage::StorageBackend;
use bento_ports::repositories::ClockPort;
use bento_ports::settings::SettingsRepositoryPort;

use crate::db::engine::{Database, DbError};
use crate::db::models::{
    Model, SettingModel, SettingSecretReferenceModel, SettingsMetaModel, format_datetime, get_model, query_models,
};

#[derive(Debug, Clone, PartialEq)]
pub struct SettingsDefaults {
    pub storage_backend: StorageBackend,
    pub telegram_configured: bool,
    pub ocr_state: IndexProviderState,
    pub embeddings_state: IndexProviderState,
    pub model_available: bool,
    pub worker_status: WorkerStatus,
    pub worker_concurrency: i64,
    pub data_paths: HashMap<String, String>,
}

impl Default for SettingsDefaults {
    fn default() -> Self {
        Self {
            storage_backend: StorageBackend::Local,
            telegram_configured: false,
            ocr_state: IndexProviderState::Disabled,
            embeddings_state: IndexProviderState::Disabled,
            model_available: false,
            worker_status: WorkerStatus::Stopped,
            worker_concurrency: 1,
            data_paths: HashMap::new(),
        }
    }
}

#[derive(Clone)]
pub struct SQLiteSettingsRepository {
    db: Database,
    clock: Arc<dyn ClockPort>,
    defaults: SettingsDefaults,
}

/// Whether `key` is a registered secret setting (None for unknown keys).
fn is_secret(key: &str) -> Option<bool> {
    SETTINGS_BY_KEY.get(key).map(|definition| definition.secret)
}

impl SQLiteSettingsRepository {
    pub fn new(db: Database, clock: Arc<dyn ClockPort>, defaults: Option<SettingsDefaults>) -> Self {
        Self {
            db,
            clock,
            defaults: defaults.unwrap_or_default(),
        }
    }

    pub fn load_sync(&self) -> Result<PersistedSettings, DbError> {
        self.db.with_conn(|conn| {
            let values = query_models::<SettingModel>(conn, &SettingModel::select_sql(), &[])?
                .into_iter()
                .map(|setting| (setting.key, setting.value))
                .collect();
            let meta = get_model::<SettingsMetaModel>(conn, &[Value::Integer(1)])?;
            let secret_references =
                query_models::<SettingSecretReferenceModel>(conn, &SettingSecretReferenceModel::select_sql(), &[])?
                    .into_iter()
                    .map(|item| {
                        (
                            item.key,
                            SecretReferenceMutation {
                                reference: item.reference,
                                configured: item.configured,
                            },
                        )
                    })
                    .collect();
            Ok(PersistedSettings {
                revision: meta.map(|meta| meta.revision).unwrap_or(0),
                values,
                secret_references,
            })
        })
    }

    pub fn compare_and_set_sync(
        &self,
        expected_revision: i64,
        values: &HashMap<String, String>,
        secret_references: &HashMap<String, SecretReferenceMutation>,
    ) -> Result<PersistedSettings, DomainError> {
        let mut secret_value_keys: Vec<String> = values
            .keys()
            .filter(|key| is_secret(key) == Some(true))
            .cloned()
            .collect();
        if !secret_value_keys.is_empty() {
            secret_value_keys.sort();
            return Err(DomainError::validation_failed(
                "Secret plaintext cannot be stored",
                bento_domain::details! {"keys" => secret_value_keys},
            ));
        }
        let mut invalid_reference_keys: Vec<String> = secret_references
            .iter()
            .filter(|(key, mutation)| {
                let reference = mutation.reference.as_deref().unwrap_or("");
                is_secret(key) != Some(true)
                    || (mutation.configured
                        && !(reference.starts_with("secure:") || reference.starts_with("desktop-secret:")))
                    || (!mutation.configured && mutation.reference.is_some())
            })
            .map(|(key, _)| key.clone())
            .collect();
        if !invalid_reference_keys.is_empty() {
            invalid_reference_keys.sort();
            return Err(DomainError::validation_failed(
                "Invalid secret reference",
                bento_domain::details! {"keys" => invalid_reference_keys},
            ));
        }
        let now = self.clock.now();
        self.db.transaction(|session| {
            let meta = get_model::<SettingsMetaModel>(session.conn(), &[Value::Integer(1)])?;
            let current_revision = meta.as_ref().map(|meta| meta.revision).unwrap_or(0);
            if meta.is_none() {
                session.insert_model(&SettingsMetaModel {
                    id: 1,
                    revision: 0,
                    updated_at: now,
                })?;
            }
            let claimed = session.update_where(
                SettingsMetaModel::TABLE,
                &[
                    ("revision", Value::Integer(expected_revision + 1)),
                    ("updated_at", Value::Text(format_datetime(&now))),
                ],
                "id = 1 AND revision = ?",
                &[Value::Integer(expected_revision)],
            )?;
            if claimed != 1 {
                let current = get_model::<SettingsMetaModel>(session.conn(), &[Value::Integer(1)])?;
                return Err(DbError::Domain(DomainError::settings_revision_conflict(
                    expected_revision,
                    current.map(|meta| meta.revision).unwrap_or(current_revision),
                )));
            }
            let mut keys: Vec<&String> = values.keys().collect();
            keys.sort();
            for key in keys {
                session.merge_model(&SettingModel {
                    key: key.clone(),
                    value: values[key].clone(),
                    updated_at: now,
                })?;
            }
            let mut reference_keys: Vec<&String> = secret_references.keys().collect();
            reference_keys.sort();
            for key in reference_keys {
                let mutation = &secret_references[key];
                if mutation.configured {
                    session.merge_model(&SettingSecretReferenceModel {
                        key: key.clone(),
                        reference: mutation.reference.clone(),
                        configured: true,
                        updated_at: now,
                    })?;
                } else {
                    session.delete_where(
                        SettingSecretReferenceModel::TABLE,
                        "\"key\" = ?",
                        &[Value::Text(key.clone())],
                    )?;
                }
            }
            Ok(())
        })?;
        Ok(self.load_sync()?)
    }

    pub fn get_public_settings_sync(&self) -> Result<PublicSettings, DbError> {
        let values: HashMap<String, String> = self.db.with_conn(|conn| {
            Ok(query_models::<SettingModel>(conn, &SettingModel::select_sql(), &[])?
                .into_iter()
                .map(|setting| (setting.key, setting.value))
                .collect())
        })?;
        let get = |key: &str| values.get(key).map(String::as_str);
        Ok(PublicSettings {
            storage_backend: enum_value(get("storage_backend"), self.defaults.storage_backend),
            telegram_configured: bool_value(get("telegram_configured"), self.defaults.telegram_configured),
            ocr_state: enum_value(get("ocr_state"), self.defaults.ocr_state),
            embeddings_state: enum_value(get("embeddings_state"), self.defaults.embeddings_state),
            model_available: bool_value(get("model_available"), self.defaults.model_available),
            worker_status: enum_value(get("worker_status"), self.defaults.worker_status),
            worker_concurrency: int_value(get("worker_concurrency"), self.defaults.worker_concurrency),
            data_paths: data_paths(&values, &self.defaults.data_paths),
        })
    }

    pub fn set_value_sync(&self, key: &str, value: &str) -> Result<(), DomainError> {
        if is_secret(key) == Some(true) {
            return Err(DomainError::validation_failed(
                "Secret plaintext cannot be stored",
                bento_domain::details! {"keys" => [key]},
            ));
        }
        let now = self.clock.now();
        self.db.transaction(|session| {
            session.merge_model(&SettingModel {
                key: key.to_string(),
                value: value.to_string(),
                updated_at: now,
            })
        })?;
        Ok(())
    }
}

/// The JSON value of a stored setting, or the raw text when it is not JSON (Python `_stored_value`).
fn stored_value(raw: &str) -> JsonValue {
    serde_json::from_str(raw).unwrap_or_else(|_| JsonValue::String(raw.to_string()))
}

/// Python `str(value)` of a decoded JSON value.
fn python_str(value: &JsonValue) -> String {
    match value {
        JsonValue::String(text) => text.clone(),
        JsonValue::Bool(true) => "True".into(),
        JsonValue::Bool(false) => "False".into(),
        JsonValue::Null => "None".into(),
        other => other.to_string(),
    }
}

fn enum_value<E: FromStr>(raw: Option<&str>, default: E) -> E {
    match raw {
        None => default,
        Some(raw) => match stored_value(raw) {
            JsonValue::String(text) => text.parse().unwrap_or(default),
            _ => default,
        },
    }
}

fn bool_value(raw: Option<&str>, default: bool) -> bool {
    let Some(raw) = raw else {
        return default;
    };
    match stored_value(raw) {
        JsonValue::Bool(value) => value,
        other => matches!(
            python_str(&other).trim().to_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
    }
}

fn int_value(raw: Option<&str>, default: i64) -> i64 {
    let Some(raw) = raw else {
        return default;
    };
    match stored_value(raw) {
        JsonValue::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|value| value.trunc() as i64))
            .unwrap_or(default),
        JsonValue::Bool(value) => i64::from(value),
        JsonValue::String(text) => text.trim().parse().unwrap_or(default),
        _ => default,
    }
}

fn data_paths(values: &HashMap<String, String>, defaults: &HashMap<String, String>) -> HashMap<String, String> {
    let mut paths = defaults.clone();
    for (key, value) in values {
        if let Some(name) = key.strip_prefix("data_path.") {
            paths.insert(name.to_string(), python_str(&stored_value(value)));
        }
    }
    paths
}

#[async_trait]
impl SettingsRepositoryPort for SQLiteSettingsRepository {
    async fn load(&self) -> Result<PersistedSettings, DomainError> {
        Ok(self.load_sync()?)
    }

    async fn compare_and_set(
        &self,
        expected_revision: i64,
        values: &HashMap<String, String>,
        secret_references: &HashMap<String, SecretReferenceMutation>,
    ) -> Result<PersistedSettings, DomainError> {
        self.compare_and_set_sync(expected_revision, values, secret_references)
    }

    async fn get_public_settings(&self) -> Result<PublicSettings, DomainError> {
        Ok(self.get_public_settings_sync()?)
    }

    async fn set_value(&self, key: &str, value: &str) -> Result<(), DomainError> {
        self.set_value_sync(key, value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::test_support::{FixedClock, migrated_database, now};
    use bento_domain::errors::{SETTINGS_REVISION_CONFLICT, VALIDATION_FAILED};

    #[tokio::test]
    async fn settings_compare_and_set_is_versioned_and_secret_safe() {
        let (dir, db) = migrated_database();
        let repository = SQLiteSettingsRepository::new(db.clone(), FixedClock::new(now()), None);
        let first = repository
            .compare_and_set(
                0,
                &HashMap::from([("worker_concurrency".to_string(), "2".to_string())]),
                &HashMap::from([(
                    "telegram_api_hash".to_string(),
                    SecretReferenceMutation {
                        reference: Some("secure:telegram-token".into()),
                        configured: true,
                    },
                )]),
            )
            .await
            .unwrap();
        assert_eq!(first.revision, 1);
        assert_eq!(
            first.values,
            HashMap::from([("worker_concurrency".to_string(), "2".to_string())])
        );
        assert!(first.secret_references["telegram_api_hash"].configured);

        let conflict = repository
            .compare_and_set(
                0,
                &HashMap::from([("worker_concurrency".to_string(), "3".to_string())]),
                &HashMap::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(conflict.code, SETTINGS_REVISION_CONFLICT);
        let secret = repository
            .compare_and_set(
                1,
                &HashMap::from([("telegram_api_hash".to_string(), "top-secret-value".to_string())]),
                &HashMap::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(secret.code, VALIDATION_FAILED);

        db.dispose();
        let dump = std::fs::read(dir.path().join("bento.sqlite3")).unwrap();
        let dump = String::from_utf8_lossy(&dump);
        assert!(!dump.contains("top-secret-value"));
        assert!(dump.contains("secure:telegram-token"));
    }

    #[tokio::test]
    async fn settings_repository_merges_defaults_and_stored_values() {
        let (_dir, db) = migrated_database();
        let defaults = SettingsDefaults {
            data_paths: HashMap::from([("db".to_string(), "data/db".to_string())]),
            ..SettingsDefaults::default()
        };
        let settings = SQLiteSettingsRepository::new(db, FixedClock::new(now()), Some(defaults));
        for (key, value) in [
            ("storage_backend", "telegram"),
            ("telegram_configured", "true"),
            ("ocr_state", "ready"),
            ("worker_status", "running"),
            ("worker_concurrency", "2"),
            ("data_path.journal", "data/journal"),
        ] {
            settings.set_value(key, value).await.unwrap();
        }
        let public = settings.get_public_settings().await.unwrap();
        assert_eq!(public.storage_backend, StorageBackend::Telegram);
        assert!(public.telegram_configured);
        assert_eq!(public.ocr_state, IndexProviderState::Ready);
        assert_eq!(public.embeddings_state, IndexProviderState::Disabled);
        assert_eq!(public.worker_status, WorkerStatus::Running);
        assert_eq!(public.worker_concurrency, 2);
        assert_eq!(
            public.data_paths,
            HashMap::from([
                ("db".to_string(), "data/db".to_string()),
                ("journal".to_string(), "data/journal".to_string())
            ])
        );
    }
}

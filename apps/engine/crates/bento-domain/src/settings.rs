//! Port of `bento/domain/settings.py`.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::indexing::IndexProviderState;
use crate::storage::StorageBackend;
use crate::str_enum;

str_enum! {
    pub enum WorkerStatus {
        Stopped = "stopped",
        Running = "running",
        Degraded = "degraded",
    }
}

str_enum! {
    pub enum SettingValueType {
        String = "string",
        Integer = "integer",
        Number = "number",
        Boolean = "boolean",
        Choice = "choice",
        Path = "path",
        Secret = "secret",
    }
}

str_enum! {
    pub enum SettingAvailability {
        Both = "both",
        Desktop = "desktop",
        Headless = "headless",
    }
}

str_enum! {
    pub enum SettingApplyMode {
        Live = "live",
        RestartWorker = "restart_worker",
        RestartServices = "restart_services",
        RestartApp = "restart_app",
    }
}

str_enum! {
    pub enum SettingSource {
        Default = "default",
        Saved = "saved",
        Environment = "environment",
        Policy = "policy",
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingDefinition {
    pub key: String,
    pub env_aliases: Vec<String>,
    pub group: String,
    pub label_key: String,
    pub help_key: String,
    pub value_type: SettingValueType,
    /// Python `Any`: `Value::Null` stands for `None`.
    pub default: Value,
    pub apply_mode: SettingApplyMode,
    pub availability: SettingAvailability,
    pub secret: bool,
    pub editable: bool,
    pub choices: Vec<String>,
    pub minimum: Option<f64>,
    pub maximum: Option<f64>,
    pub probe: Option<String>,
    /// Shown only under the "Advanced" disclosure of its group.
    pub advanced: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretReferenceMutation {
    pub reference: Option<String>,
    pub configured: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PersistedSettings {
    pub revision: i64,
    pub values: HashMap<String, String>,
    pub secret_references: HashMap<String, SecretReferenceMutation>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectiveSetting {
    pub key: String,
    pub value: Option<Value>,
    pub source: SettingSource,
    pub locked: bool,
    pub configured: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectiveSettingsSnapshot {
    pub revision: i64,
    pub values: HashMap<String, EffectiveSetting>,
}

impl EffectiveSettingsSnapshot {
    /// Every non-secret value (secrets carry `configured` instead of a value).
    pub fn plain_values(&self) -> HashMap<String, Value> {
        self.values
            .iter()
            .filter(|(_, item)| item.configured.is_none())
            .map(|(key, item)| (key.clone(), item.value.clone().unwrap_or(Value::Null)))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldIssue {
    pub key: String,
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeResult {
    pub key: String,
    pub status: String,
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestartPlan {
    pub mode: SettingApplyMode,
    pub affected_keys: Vec<String>,
    pub services: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsValidationResult {
    pub valid: bool,
    pub errors: Vec<FieldIssue>,
    pub warnings: Vec<FieldIssue>,
    pub probes: Vec<ProbeResult>,
    pub restart_plan: RestartPlan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicSettings {
    pub storage_backend: StorageBackend,
    pub telegram_configured: bool,
    pub ocr_state: IndexProviderState,
    pub embeddings_state: IndexProviderState,
    pub model_available: bool,
    pub worker_status: WorkerStatus,
    pub worker_concurrency: i64,
    pub data_paths: HashMap<String, String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_values_leave_out_secrets() {
        let snapshot = EffectiveSettingsSnapshot {
            revision: 1,
            values: HashMap::from([
                (
                    "a".to_string(),
                    EffectiveSetting {
                        key: "a".into(),
                        value: Some(Value::from(1)),
                        source: SettingSource::Default,
                        locked: false,
                        configured: None,
                    },
                ),
                (
                    "s".to_string(),
                    EffectiveSetting {
                        key: "s".into(),
                        value: None,
                        source: SettingSource::Environment,
                        locked: true,
                        configured: Some(true),
                    },
                ),
            ]),
        };
        assert_eq!(
            snapshot.plain_values(),
            HashMap::from([("a".to_string(), Value::from(1))])
        );
    }
}

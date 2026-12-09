//! Editable settings validation enforces each constraint.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Map, Value, json};

use bento_domain::errors::DomainError;
use bento_domain::settings::{PersistedSettings, PublicSettings, SecretReferenceMutation};
use bento_ports::settings::SettingsRepositoryPort;

use super::{EditableSettingsService, EditableSettingsServiceOptions};

struct EmptySettings;

#[async_trait]
impl SettingsRepositoryPort for EmptySettings {
    async fn load(&self) -> Result<PersistedSettings, DomainError> {
        Ok(PersistedSettings::default())
    }

    async fn compare_and_set(
        &self,
        _expected_revision: i64,
        _values: &HashMap<String, String>,
        _secret_references: &HashMap<String, SecretReferenceMutation>,
    ) -> Result<PersistedSettings, DomainError> {
        unreachable!("validation never writes")
    }

    async fn get_public_settings(&self) -> Result<PublicSettings, DomainError> {
        unreachable!("validation never reads public settings")
    }

    async fn set_value(&self, _key: &str, _value: &str) -> Result<(), DomainError> {
        unreachable!("validation never writes")
    }
}

#[tokio::test]
async fn editable_settings_validation_enforces_constraints() {
    let service = EditableSettingsService::new(
        Arc::new(EmptySettings),
        EditableSettingsServiceOptions {
            environ: Some(HashMap::new()),
            runtime_mode: "desktop".to_string(),
            ..Default::default()
        },
    );
    let cases: [(Value, bool); 8] = [
        (
            json!({"telegram_parallel_transfers": 4, "telegram_part_size_mb": 64, "inbox_keep_hours": 0}),
            true,
        ),
        (json!({"telegram_parallel_transfers": 5}), false),
        (json!({"telegram_part_size_mb": 1951}), false),
        (json!({"trash_retention_days": 0}), false),
        (json!({"cache_max_gb": 0.5}), false),
        (json!({"backup_bandwidth_limit_kbps": -1}), false),
        (json!({"backup_pause_on_battery": "maybe"}), false),
        (
            json!({"storage_backend": "fake", "relay_url": "wss://relay.example"}),
            true,
        ),
    ];
    for (values, valid) in cases {
        let values: Map<String, Value> = values.as_object().cloned().unwrap();
        let result = service.validate(&values, None, false).await.unwrap();
        assert_eq!(result.valid, valid, "{values:?}: {:?}", result.errors);
    }
}

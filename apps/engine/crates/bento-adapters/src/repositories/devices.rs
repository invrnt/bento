//! Port of `bento/adapters/repositories/devices.py`.

use async_trait::async_trait;
use rusqlite::types::Value;

use bento_domain::devices::Device;
use bento_domain::errors::DomainError;
use bento_ports::pairing::DeviceRepositoryPort;

use crate::db::engine::{Database, DbError};
use crate::db::models::{DeviceModel, Model, get_model, query_models};
use crate::repositories::mappers::{device_from_model, device_to_model};

#[derive(Clone)]
pub struct SQLiteDeviceRepository {
    db: Database,
}

impl SQLiteDeviceRepository {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub fn list_sync(&self, include_removed: bool) -> Result<Vec<Device>, DbError> {
        let filter = if include_removed {
            ""
        } else {
            " WHERE devices.removed_at IS NULL"
        };
        let sql = format!(
            "{}{filter} ORDER BY devices.added_at, devices.id",
            DeviceModel::select_sql()
        );
        self.db.with_conn(|conn| {
            Ok(query_models::<DeviceModel>(conn, &sql, &[])?
                .iter()
                .map(device_from_model)
                .collect())
        })
    }

    pub fn get_sync(&self, device_id: &str) -> Result<Option<Device>, DbError> {
        self.db.with_conn(|conn| {
            Ok(get_model::<DeviceModel>(conn, &[Value::Text(device_id.to_string())])?
                .as_ref()
                .map(device_from_model))
        })
    }

    pub fn save_sync(&self, device: &Device) -> Result<(), DbError> {
        self.db.transaction(|session| {
            if device.current {
                // Only one row describes this device.
                session.update_where(
                    DeviceModel::TABLE,
                    &[("is_current", Value::Integer(0))],
                    "id != ? AND is_current = 1",
                    &[Value::Text(device.id.clone())],
                )?;
            }
            session.merge_model(&device_to_model(device))
        })
    }
}

#[async_trait]
impl DeviceRepositoryPort for SQLiteDeviceRepository {
    async fn list(&self, include_removed: bool) -> Result<Vec<Device>, DomainError> {
        Ok(self.list_sync(include_removed)?)
    }

    async fn get(&self, device_id: &str) -> Result<Option<Device>, DomainError> {
        Ok(self.get_sync(device_id)?)
    }

    async fn save(&self, device: &Device) -> Result<(), DomainError> {
        Ok(self.save_sync(device)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::test_support::{migrated_database, now};
    use bento_domain::devices::DevicePlatform;

    fn device(id: &str, current: bool) -> Device {
        Device {
            id: id.into(),
            name: id.into(),
            platform: DevicePlatform::Linux,
            public_key: "pk".into(),
            added_at: now(),
            telegram_auth_hash: None,
            last_seen_at: None,
            removed_at: None,
            current,
            introduced_by: None,
            first_seen_at: None,
            reviewed_at: None,
        }
    }

    #[tokio::test]
    async fn only_one_device_is_current_and_removed_ones_are_hidden() {
        let (_dir, db) = migrated_database();
        let devices = SQLiteDeviceRepository::new(db);
        devices.save(&device("dev_a", true)).await.unwrap();
        devices.save(&device("dev_b", true)).await.unwrap();
        assert!(!devices.get("dev_a").await.unwrap().unwrap().current);
        assert!(devices.get("dev_b").await.unwrap().unwrap().current);

        let mut removed = device("dev_c", false);
        removed.removed_at = Some(now());
        devices.save(&removed).await.unwrap();
        assert_eq!(devices.list(false).await.unwrap().len(), 2);
        assert_eq!(devices.list(true).await.unwrap().len(), 3);
        assert_eq!(devices.get("missing").await.unwrap(), None);
    }
}

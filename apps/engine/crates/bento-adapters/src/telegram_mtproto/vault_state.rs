//! Device-local SQLite bookkeeping of the Telegram vault features.
//!
//! Backend-agnostic: the same adapters serve the MTProto client and the fake cloud. String values in `sync_state`
//! (`VaultStatePort`) go through `crate::sync::store`, shared with the sync engine.
//!
//! `bento-adapters` does not depend on `bento-application`, so the application ports (`VaultUsagePort`,
//! `StorageBackendPreferencePort`, `InboxItemStorePort`) are implemented by thin wrappers in
//! `bento_infrastructure::mtproto::wiring`; these types carry the behavior as inherent methods.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, Row, params};

use bento_domain::errors::{DomainError, SETTINGS_REVISION_CONFLICT};
use bento_domain::spaces::SpaceScope;
use bento_domain::vault::VaultUsage;
use bento_ports::inbox::{InboxRecord, InboxState};
use bento_ports::settings::SettingsRepositoryPort;

use crate::db::engine::{Database, DbError};
use crate::db::models::{format_datetime, parse_datetime};
use crate::repositories::space_filter::in_scope;

/// Library size shown as "en tu nube": every personal asset that is not in the trash (`Space.usage` counts the
/// shared ones).
#[derive(Clone)]
pub struct SQLiteVaultUsage {
    db: Database,
}

impl SQLiteVaultUsage {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub async fn usage(&self) -> Result<VaultUsage, DomainError> {
        let (files, bytes) = self
            .db
            .with_conn_async(|conn| {
                Ok(conn.query_row(
                    &format!(
                        "SELECT count(*), CAST(total(size_bytes) AS INTEGER) FROM assets WHERE deleted_at IS NULL AND {}",
                        in_scope("assets", "assets", &SpaceScope::default())
                    ),
                    [],
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
                )?)
            })
            .await?;
        Ok(VaultUsage { files, bytes })
    }
}

/// Once a vault exists, a saved "Solo este equipo" (`local`) choice becomes `telegram`.
#[derive(Clone)]
pub struct SQLiteStorageBackendPreference {
    settings: Arc<dyn SettingsRepositoryPort>,
}

impl SQLiteStorageBackendPreference {
    pub fn new(settings: Arc<dyn SettingsRepositoryPort>) -> Self {
        Self { settings }
    }

    pub async fn prefer_telegram(&self) -> Result<(), DomainError> {
        for _ in 0..3 {
            let persisted = self.settings.load().await?;
            let Some(raw) = persisted.values.get("storage_backend") else {
                return Ok(());
            };
            if !decoded_is(raw, "local") {
                return Ok(());
            }
            let values = HashMap::from([("storage_backend".to_string(), serde_json::json!("telegram").to_string())]);
            match self
                .settings
                .compare_and_set(persisted.revision, &values, &HashMap::new())
                .await
            {
                Ok(_) => return Ok(()),
                Err(error) if error.code == SETTINGS_REVISION_CONFLICT => continue,
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

/// `json.loads(raw) == expected`, falling back to the raw string when it is not JSON.
fn decoded_is(raw: &str, expected: &str) -> bool {
    match serde_json::from_str::<serde_json::Value>(raw) {
        Ok(value) => value.as_str() == Some(expected),
        Err(_) => raw == expected,
    }
}

/// `inbox_items`: what this device did with each Inbox message (`InboxItemStorePort`).
#[derive(Clone)]
pub struct SQLiteInboxItems {
    db: Database,
}

const INBOX_COLUMNS: &str = "message_id, state, asset_id, error_code, created_at, updated_at";

impl SQLiteInboxItems {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub async fn get(&self, message_id: i64) -> Result<Option<InboxRecord>, DomainError> {
        let record = self
            .db
            .with_conn_async(move |conn| {
                let sql = format!("SELECT {INBOX_COLUMNS} FROM inbox_items WHERE message_id = ?1");
                let row = conn.query_row(&sql, params![message_id], raw_row).optional()?;
                row.map(record).transpose()
            })
            .await?;
        Ok(record)
    }

    /// `session.merge`: insert or replace every column of the row.
    pub async fn save(&self, record: &InboxRecord) -> Result<(), DomainError> {
        let record = record.clone();
        self.db
            .with_conn_async(move |conn| {
                conn.execute(
                    "INSERT INTO inbox_items (message_id, state, asset_id, error_code, created_at, updated_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
                     ON CONFLICT(message_id) DO UPDATE SET state = excluded.state, asset_id = excluded.asset_id, \
                     error_code = excluded.error_code, created_at = excluded.created_at, \
                     updated_at = excluded.updated_at",
                    params![
                        record.message_id,
                        record.state.as_str(),
                        record.asset_id,
                        record.error_code,
                        format_datetime(&record.created_at),
                        format_datetime(&record.updated_at),
                    ],
                )?;
                Ok(())
            })
            .await?;
        Ok(())
    }

    pub async fn in_state(
        &self,
        state: InboxState,
        updated_before: Option<DateTime<Utc>>,
        limit: i64,
    ) -> Result<Vec<InboxRecord>, DomainError> {
        let records = self
            .db
            .with_conn_async(move |conn| {
                let mut sql = format!("SELECT {INBOX_COLUMNS} FROM inbox_items WHERE state = ?1");
                let mut values: Vec<rusqlite::types::Value> = vec![state.as_str().to_string().into()];
                if let Some(before) = updated_before {
                    sql.push_str(" AND updated_at <= ?2");
                    values.push(format_datetime(&before).into());
                }
                sql.push_str(&format!(" ORDER BY message_id LIMIT {}", limit.max(0)));
                let mut statement = conn.prepare(&sql)?;
                let rows = statement.query_map(rusqlite::params_from_iter(values), raw_row)?;
                let mut records = Vec::new();
                for row in rows {
                    records.push(record(row?)?);
                }
                Ok(records)
            })
            .await?;
        Ok(records)
    }
}

type RawInboxRow = (i64, String, Option<String>, Option<String>, String, Option<String>);

fn raw_row(row: &Row<'_>) -> rusqlite::Result<RawInboxRow> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
    ))
}

fn record(row: RawInboxRow) -> Result<InboxRecord, DbError> {
    let (message_id, state, asset_id, error_code, created_at, updated_at) = row;
    let state: InboxState = state
        .parse()
        .map_err(|_| DbError::invalid(format!("unknown inbox state {state:?}")))?;
    let created_at =
        parse_datetime(&created_at).ok_or_else(|| DbError::invalid(format!("invalid datetime {created_at:?}")))?;
    let updated_at = updated_at.as_deref().and_then(parse_datetime).unwrap_or(created_at);
    Ok(InboxRecord {
        message_id,
        state,
        created_at,
        updated_at,
        asset_id,
        error_code,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_backend_values_decode() {
        assert!(decoded_is("\"local\"", "local"));
        assert!(decoded_is("local", "local"));
        assert!(!decoded_is("\"telegram\"", "local"));
        assert!(!decoded_is("1", "local"));
    }

    #[test]
    fn inbox_rows_map_to_records() {
        let created = "2026-01-01 12:00:00.000000".to_string();
        let mapped = record((7, "done".into(), Some("ast_1".into()), None, created.clone(), None)).unwrap();
        assert_eq!(mapped.message_id, 7);
        assert_eq!(mapped.state, InboxState::Done);
        assert_eq!(mapped.updated_at, mapped.created_at);
        assert!(record((7, "nope".into(), None, None, created, None)).is_err());
    }
}

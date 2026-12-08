//! Port of `bento/adapters/manifest/sqlite_manifest.py`.
//!
//! Manifest events live in SQLite, mirrored to `<journal_dir>/manifest-events.jsonl`. `append` adds one line to
//! the mirror (O(1)); `export_jsonl` rewrites the whole mirror from the database, which stays the source of truth.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Timelike, Utc};
use serde_json::{Map, Value as JsonValue};

use bento_domain::errors::DomainError;
use bento_domain::manifest::{ManifestEntityType, ManifestEvent, ManifestEventType};
use bento_ports::manifest::ManifestJournalPort;
use bento_ports::repositories::ClockPort;

use crate::db::engine::{Database, DbError};
use crate::db::models::{ManifestEventModel, Model, PyJsonStyle, python_json_dumps, query_models};
use crate::repositories::ids::new_id;
use crate::repositories::mappers::manifest_event_from_model;

pub const JOURNAL_FILENAME: &str = "manifest-events.jsonl";

#[derive(Clone)]
pub struct SQLiteManifestJournal {
    db: Database,
    clock: Arc<dyn ClockPort>,
    journal_dir: PathBuf,
}

impl SQLiteManifestJournal {
    pub fn new(db: Database, clock: Arc<dyn ClockPort>, journal_dir: impl Into<PathBuf>) -> Self {
        Self {
            db,
            clock,
            journal_dir: journal_dir.into(),
        }
    }

    pub fn journal_dir(&self) -> &Path {
        &self.journal_dir
    }

    pub fn journal_path(&self) -> PathBuf {
        self.journal_dir.join(JOURNAL_FILENAME)
    }

    pub fn append_sync(
        &self,
        type_: ManifestEventType,
        entity_type: ManifestEntityType,
        entity_id: &str,
        payload: Map<String, JsonValue>,
    ) -> Result<ManifestEvent, DbError> {
        let event = ManifestEvent {
            id: new_id("event"),
            type_,
            entity_type,
            entity_id: entity_id.to_string(),
            payload,
            created_at: self.clock.now(),
        };
        let model = ManifestEventModel {
            id: event.id.clone(),
            type_: event.type_.as_str().to_string(),
            entity_type: event.entity_type.as_str().to_string(),
            entity_id: event.entity_id.clone(),
            payload_json: JsonValue::Object(event.payload.clone()),
            created_at: event.created_at,
        };
        self.db.transaction(|session| session.insert_model(&model))?;
        self.append_line(&event)?;
        Ok(event)
    }

    fn append_line(&self, event: &ManifestEvent) -> Result<(), DbError> {
        let target = self.journal_path();
        if !target.is_file() {
            return self.export_all();
        }
        let mut line = event_line(event);
        line.push('\n');
        // One O_APPEND write per event: lines from the API and worker processes never interleave.
        let mut file = std::fs::OpenOptions::new().append(true).open(&target)?;
        file.write_all(line.as_bytes())?;
        Ok(())
    }

    /// Rewrite the whole mirror from the database (Python `_export_all`).
    pub fn export_all(&self) -> Result<(), DbError> {
        let events = self.db.with_conn(|conn| {
            let sql = format!(
                "{} ORDER BY manifest_events.rowid ASC",
                ManifestEventModel::select_sql()
            );
            query_models::<ManifestEventModel>(conn, &sql, &[])?
                .iter()
                .map(manifest_event_from_model)
                .collect::<Result<Vec<_>, DbError>>()
        })?;
        std::fs::create_dir_all(&self.journal_dir)?;
        let target = self.journal_path();
        let temporary = self.journal_dir.join("manifest-events.jsonl.tmp");
        {
            let mut handle = std::io::BufWriter::new(std::fs::File::create(&temporary)?);
            for event in &events {
                handle.write_all(event_line(event).as_bytes())?;
                handle.write_all(b"\n")?;
            }
            handle.flush()?;
        }
        std::fs::rename(&temporary, &target)?;
        Ok(())
    }
}

/// Python `datetime.isoformat()` of an aware UTC datetime.
pub fn python_isoformat(value: &DateTime<Utc>) -> String {
    let naive = value.naive_utc();
    if naive.nanosecond() / 1000 == 0 {
        format!("{}+00:00", naive.format("%Y-%m-%dT%H:%M:%S"))
    } else {
        format!("{}+00:00", naive.format("%Y-%m-%dT%H:%M:%S%.6f"))
    }
}

/// One journal line (without the newline): `json.dumps(_event_payload(event), ensure_ascii=False, sort_keys=True)`.
pub fn event_line(event: &ManifestEvent) -> String {
    let mut payload = Map::new();
    payload.insert("id".into(), JsonValue::String(event.id.clone()));
    payload.insert("type".into(), JsonValue::String(event.type_.as_str().to_string()));
    payload.insert(
        "entity_type".into(),
        JsonValue::String(event.entity_type.as_str().to_string()),
    );
    payload.insert("entity_id".into(), JsonValue::String(event.entity_id.clone()));
    payload.insert("payload".into(), JsonValue::Object(event.payload.clone()));
    payload.insert(
        "created_at".into(),
        JsonValue::String(python_isoformat(&event.created_at)),
    );
    python_json_dumps(&JsonValue::Object(payload), PyJsonStyle::JOURNAL)
}

#[async_trait]
impl ManifestJournalPort for SQLiteManifestJournal {
    async fn next_id(&self) -> Result<String, DomainError> {
        Ok(new_id("event"))
    }

    async fn append(
        &self,
        r#type: ManifestEventType,
        entity_type: ManifestEntityType,
        entity_id: &str,
        payload: Map<String, JsonValue>,
    ) -> Result<ManifestEvent, DomainError> {
        Ok(self.append_sync(r#type, entity_type, entity_id, payload)?)
    }

    async fn export_jsonl(&self) -> Result<(), DomainError> {
        Ok(self.export_all()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::test_support::{FixedClock, migrated_database, now};

    fn rows(path: &Path) -> Vec<JsonValue> {
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[tokio::test]
    async fn manifest_append_and_idempotent_jsonl_export() {
        let (dir, db) = migrated_database();
        let manifest = SQLiteManifestJournal::new(db, FixedClock::new(now()), dir.path().join("journal"));
        manifest
            .append(
                ManifestEventType::AssetCreated,
                ManifestEntityType::Asset,
                "asset_1",
                bento_domain::details! {"filename" => "receipt.pdf"},
            )
            .await
            .unwrap();
        manifest
            .append(
                ManifestEventType::FolderCreated,
                ManifestEntityType::Folder,
                "folder_1",
                bento_domain::details! {"name" => "Docs"},
            )
            .await
            .unwrap();

        manifest.export_jsonl().await.unwrap();
        let target = dir.path().join("journal").join(JOURNAL_FILENAME);
        let first = std::fs::read_to_string(&target).unwrap();
        manifest.export_jsonl().await.unwrap();
        let second = std::fs::read_to_string(&target).unwrap();
        assert_eq!(first, second);
        let rows = rows(&target);
        assert_eq!(
            rows.iter().map(|row| row["type"].as_str().unwrap()).collect::<Vec<_>>(),
            vec!["asset_created", "folder_created"]
        );
        assert_eq!(rows[0]["payload"], serde_json::json!({"filename": "receipt.pdf"}));
        assert_eq!(rows[0]["created_at"], "2026-01-01T12:00:00+00:00");
        assert!(
            first
                .lines()
                .next()
                .unwrap()
                .starts_with("{\"created_at\": \"2026-01-01T12:00:00+00:00\", \"entity_id\": \"asset_1\"")
        );
    }

    #[tokio::test]
    async fn manifest_append_adds_one_line_without_reexporting() {
        let (dir, db) = migrated_database();
        let manifest = SQLiteManifestJournal::new(db, FixedClock::new(now()), dir.path().join("journal"));
        let target = dir.path().join("journal").join(JOURNAL_FILENAME);
        for index in 0..3 {
            manifest
                .append(
                    ManifestEventType::AssetCreated,
                    ManifestEntityType::Asset,
                    &format!("asset_{index}"),
                    bento_domain::details! {"n" => index},
                )
                .await
                .unwrap();
        }
        assert_eq!(
            rows(&target)
                .iter()
                .map(|row| row["entity_id"].as_str().unwrap().to_string())
                .collect::<Vec<_>>(),
            vec!["asset_0", "asset_1", "asset_2"]
        );
        // A line appended to the mirror survives the next append, which a full re-export would have dropped.
        let mut file = std::fs::OpenOptions::new().append(true).open(&target).unwrap();
        file.write_all(b"{\"marker\": true}\n").unwrap();
        manifest
            .append(
                ManifestEventType::FolderCreated,
                ManifestEntityType::Folder,
                "folder_1",
                Map::new(),
            )
            .await
            .unwrap();
        let rows = rows(&target);
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[3]["marker"], true);
        assert_eq!(rows[4]["entity_id"], "folder_1");
    }

    #[test]
    fn isoformat_matches_python() {
        let value = now();
        assert_eq!(python_isoformat(&value), "2026-01-01T12:00:00+00:00");
        let micro = value + chrono::Duration::microseconds(1500);
        assert_eq!(python_isoformat(&micro), "2026-01-01T12:00:00.001500+00:00");
    }
}

//! Port of `bento/adapters/repositories/asset_sources.py`.

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use rusqlite::types::Value;

use bento_domain::asset_sources::{AssetSource, AssetSourceKind};
use bento_domain::errors::DomainError;
use bento_ports::indexing::AssetSourceKindsPort;
use bento_ports::repositories::AssetSourceRepositoryPort;

use crate::db::engine::{Database, DbError, Session};
use crate::db::models::{AssetSourceModel, Model, get_model, query_models};
use crate::repositories::batching::{chunks, in_condition};
use crate::repositories::mappers::{asset_source_from_model, asset_source_to_model};

/// `AssetSourceRepositoryPort` and `AssetSourceKindsPort` over `asset_sources`. Writes go through the session
/// helpers (no raw DML) so change capture sees every row.
#[derive(Clone)]
pub struct SqlAssetSourceRepository {
    db: Database,
}

impl SqlAssetSourceRepository {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub fn add_sync(&self, source: &AssetSource) -> Result<(), DbError> {
        self.db
            .transaction(|session| add(session, asset_source_to_model(source)))
    }

    pub fn for_asset_sync(&self, asset_id: &str) -> Result<Vec<AssetSource>, DbError> {
        self.db.with_conn(|conn| {
            let sql = format!(
                "{} WHERE asset_sources.asset_id = ? ORDER BY asset_sources.added_at, asset_sources.device_id, \
                 asset_sources.kind, asset_sources.label",
                AssetSourceModel::select_sql()
            );
            let rows = query_models::<AssetSourceModel>(conn, &sql, &[Value::Text(asset_id.to_string())])?;
            Ok(rows.iter().filter_map(asset_source_from_model).collect())
        })
    }

    pub fn kinds_for_assets_sync(
        &self,
        asset_ids: &[String],
    ) -> Result<HashMap<String, HashSet<AssetSourceKind>>, DbError> {
        let mut by_asset: HashMap<String, HashSet<AssetSourceKind>> = HashMap::new();
        if asset_ids.is_empty() {
            return Ok(by_asset);
        }
        self.db.with_conn(|conn| {
            for batch in chunks(asset_ids) {
                let (condition, params) = in_condition("asset_id", &batch);
                let mut statement = conn.prepare(&format!(
                    "SELECT DISTINCT asset_id, kind FROM asset_sources WHERE {condition}"
                ))?;
                let rows = statement.query_map(rusqlite::params_from_iter(params.iter()), |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?;
                for row in rows {
                    let (asset_id, raw_kind) = row?;
                    if let Ok(kind) = raw_kind.parse::<AssetSourceKind>() {
                        by_asset.entry(asset_id).or_default().insert(kind);
                    }
                }
            }
            Ok(())
        })?;
        Ok(by_asset)
    }

    pub fn copy_sync(&self, from_asset_id: &str, to_asset_id: &str) -> Result<(), DbError> {
        if from_asset_id == to_asset_id {
            return Ok(());
        }
        self.db.transaction(|session| {
            let sql = format!("{} WHERE asset_sources.asset_id = ?", AssetSourceModel::select_sql());
            let rows =
                query_models::<AssetSourceModel>(session.conn(), &sql, &[Value::Text(from_asset_id.to_string())])?;
            for row in rows {
                add(
                    session,
                    AssetSourceModel {
                        asset_id: to_asset_id.to_string(),
                        ..row
                    },
                )?;
            }
            Ok(())
        })
    }
}

/// Insert, or fill a missing `bucket_kind` on the existing row; the first `added_at` is kept.
fn add(session: &mut Session<'_>, model: AssetSourceModel) -> Result<(), DbError> {
    let existing = get_model::<AssetSourceModel>(session.conn(), &model.key_values())?;
    match existing {
        None => session.insert_model(&model),
        Some(existing) => {
            if existing.bucket_kind.is_none() && model.bucket_kind.is_some() {
                session.update_where(
                    AssetSourceModel::TABLE,
                    &[("bucket_kind", Value::from(model.bucket_kind.clone()))],
                    "asset_id = ? AND device_id = ? AND kind = ? AND label = ?",
                    &existing.key_values(),
                )?;
            }
            Ok(())
        }
    }
}

#[async_trait]
impl AssetSourceRepositoryPort for SqlAssetSourceRepository {
    async fn add(&self, source: &AssetSource) -> Result<(), DomainError> {
        Ok(self.add_sync(source)?)
    }

    async fn for_asset(&self, asset_id: &str) -> Result<Vec<AssetSource>, DomainError> {
        Ok(self.for_asset_sync(asset_id)?)
    }

    async fn copy(&self, from_asset_id: &str, to_asset_id: &str) -> Result<(), DomainError> {
        Ok(self.copy_sync(from_asset_id, to_asset_id)?)
    }
}

#[async_trait]
impl AssetSourceKindsPort for SqlAssetSourceRepository {
    async fn kinds_for_assets(
        &self,
        asset_ids: &[String],
    ) -> Result<HashMap<String, HashSet<AssetSourceKind>>, DomainError> {
        Ok(self.kinds_for_assets_sync(asset_ids)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::test_support::{make_asset, migrated_database, now};
    use crate::repositories::assets::SQLiteAssetRepository;
    use bento_domain::assets::{AssetKind, AssetMode};
    use bento_domain::media_buckets::BucketKind;
    use bento_ports::repositories::AssetRepositoryPort;

    fn source(asset_id: &str) -> AssetSource {
        AssetSource {
            asset_id: asset_id.into(),
            device_id: "dev_phone".into(),
            kind: AssetSourceKind::PhoneFolder,
            label: Some("Cámara".into()),
            bucket_kind: Some(BucketKind::Camera),
            added_at: now(),
        }
    }

    #[tokio::test]
    async fn add_is_idempotent_and_copy_carries_every_row() {
        let (_dir, db) = migrated_database();
        let assets = SQLiteAssetRepository::new(db.clone());
        for (asset_id, sha) in [("asset_1", "a"), ("asset_2", "b")] {
            assets
                .add(&make_asset(
                    asset_id,
                    &sha.repeat(64),
                    None,
                    AssetKind::Image,
                    AssetMode::Photos,
                ))
                .await
                .unwrap();
        }
        let sources = SqlAssetSourceRepository::new(db);

        sources
            .add(&AssetSource {
                bucket_kind: None,
                ..source("asset_1")
            })
            .await
            .unwrap();
        sources
            .add(&AssetSource {
                added_at: now() + chrono::TimeDelta::hours(1),
                ..source("asset_1")
            })
            .await
            .unwrap();
        sources
            .add(&AssetSource {
                kind: AssetSourceKind::Upload,
                label: None,
                bucket_kind: None,
                device_id: "dev_pc".into(),
                ..source("asset_1")
            })
            .await
            .unwrap();

        let stored = sources.for_asset("asset_1").await.unwrap();
        assert_eq!(stored.len(), 2);
        let phone = stored
            .iter()
            .find(|item| item.kind == AssetSourceKind::PhoneFolder)
            .unwrap();
        assert_eq!(phone.added_at, now());
        assert_eq!(phone.bucket_kind, Some(BucketKind::Camera));
        assert_eq!(phone.label.as_deref(), Some("Cámara"));
        let upload = stored.iter().find(|item| item.kind == AssetSourceKind::Upload).unwrap();
        assert_eq!(upload.label, None);
        assert_eq!(upload.device_id, "dev_pc");

        sources.copy("asset_1", "asset_2").await.unwrap();
        sources.copy("asset_1", "asset_2").await.unwrap();
        let copied: HashSet<(String, AssetSourceKind, Option<String>)> = sources
            .for_asset("asset_2")
            .await
            .unwrap()
            .into_iter()
            .map(|item| (item.device_id, item.kind, item.label))
            .collect();
        assert_eq!(
            copied,
            HashSet::from([
                (
                    "dev_phone".to_string(),
                    AssetSourceKind::PhoneFolder,
                    Some("Cámara".to_string())
                ),
                ("dev_pc".to_string(), AssetSourceKind::Upload, None),
            ])
        );
        assert!(sources.for_asset("missing").await.unwrap().is_empty());

        let kinds = sources
            .kinds_for_assets(&["asset_1".to_string(), "missing".to_string()])
            .await
            .unwrap();
        assert_eq!(
            kinds["asset_1"],
            HashSet::from([AssetSourceKind::PhoneFolder, AssetSourceKind::Upload])
        );
        assert!(!kinds.contains_key("missing"));
    }
}

//! SQLite adapter for `ThumbnailPackCatalogPort`.

use std::collections::HashMap;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rusqlite::types::Value;

use bento_domain::errors::DomainError;
use bento_domain::thumbnail_pack::{PackFormat, PackIndexEntry};
use bento_ports::thumbnail_packs::{
    PackLookup, PackPrefetchCandidate, SavePack, ThumbnailPackCatalogPort, UnpackedThumbnailCandidate,
};

use crate::backup::pipeline::COPIES_BEING_UNDONE;
use crate::db::engine::{Database, DbError};
use crate::db::models::{BlobRefModel, Model, ThumbnailPackEntryModel, ThumbnailPackModel, query_models, read_column};
use crate::repositories::mappers::{blob_refs_by_id, merge_blob_ref};
use crate::repositories::space_filter::BLOB_OF_ITS_SPACE;

/// Packs of one asset looked at for one this version can read.
const MAX_PACKS_TRIED: usize = 8;

#[derive(Clone)]
pub struct SQLiteThumbnailPackCatalog {
    db: Database,
}

fn entry_model(pack_id: &str, item: &PackIndexEntry, payload_offset: i64) -> ThumbnailPackEntryModel {
    ThumbnailPackEntryModel {
        pack_id: pack_id.to_string(),
        asset_id: item.asset_id.clone(),
        width: Some(item.width),
        height: Some(item.height),
        format: Some(item.fmt.label().to_string()),
        payload_offset: Some(payload_offset),
        byte_offset: Some(item.offset),
        byte_length: Some(item.length),
    }
}

impl SQLiteThumbnailPackCatalog {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub fn lookup_for_asset_sync(&self, asset_id: &str) -> Result<Option<PackLookup>, DbError> {
        self.db.with_conn(|conn| {
            let pack_columns = ThumbnailPackModel::COLUMNS.len();
            let entry_columns = ThumbnailPackEntryModel::COLUMNS.len();
            let sql = format!(
                "SELECT {}, {}, {} FROM thumbnail_packs \
                 JOIN thumbnail_pack_entries ON thumbnail_pack_entries.pack_id = thumbnail_packs.id \
                 JOIN blob_refs ON blob_refs.id = thumbnail_packs.blob_ref_id \
                 JOIN assets ON assets.id = thumbnail_pack_entries.asset_id \
                 WHERE thumbnail_pack_entries.asset_id = ? AND thumbnail_packs.deleted_at IS NULL \
                 AND thumbnail_packs.space_id = assets.space_id AND {BLOB_OF_ITS_SPACE} \
                 ORDER BY thumbnail_packs.created_at DESC, thumbnail_packs.id DESC LIMIT {MAX_PACKS_TRIED}",
                ThumbnailPackModel::select_columns("thumbnail_packs"),
                ThumbnailPackEntryModel::select_columns("thumbnail_pack_entries"),
                BlobRefModel::select_columns("blob_refs"),
            );
            let mut statement = conn.prepare(&sql)?;
            let rows = statement
                .query_map([asset_id], |row| {
                    Ok((
                        ThumbnailPackModel::from_row_at(row, 0)?,
                        ThumbnailPackEntryModel::from_row_at(row, pack_columns)?,
                        BlobRefModel::from_row_at(row, pack_columns + entry_columns)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let models: Vec<BlobRefModel> = rows.iter().map(|row| row.2.clone()).collect();
            let mut refs = blob_refs_by_id(conn, &models)?;
            // The newest one this version can read.
            let found = rows
                .into_iter()
                .find_map(|(pack, entry, blob)| Some((pack, entry, refs.remove(&blob.id)?)));
            let Some((pack, entry, blob_ref)) = found else {
                return Ok(None);
            };
            Ok(Some(PackLookup {
                pack_id: pack.id,
                blob_ref,
                asset_id: entry.asset_id,
                width: entry.width,
                height: entry.height,
                fmt: entry
                    .format
                    .as_deref()
                    .filter(|format| !format.is_empty())
                    .map(|format| PackFormat::from_label(Some(format))),
                payload_offset: entry.payload_offset,
                byte_offset: entry.byte_offset,
                byte_length: entry.byte_length,
            }))
        })
    }

    /// Assets of one space with a stored thumbnail not yet covered by any active pack, newest `taken_local` first.
    pub fn unpacked_candidates_sync(
        &self,
        limit: i64,
        space_id: &str,
    ) -> Result<Vec<UnpackedThumbnailCandidate>, DbError> {
        self.db.with_conn(|conn| {
            let sql = format!(
                "SELECT assets.id, assets.taken_local, thumbnails.width, thumbnails.height, thumbnails.created_at, {} \
                 FROM assets JOIN thumbnails ON thumbnails.asset_id = assets.id \
                 JOIN blob_refs ON blob_refs.id = thumbnails.blob_ref_id \
                 WHERE assets.space_id = ? AND assets.deleted_at IS NULL AND {BLOB_OF_ITS_SPACE} AND assets.id NOT IN (\
                 SELECT thumbnail_pack_entries.asset_id FROM thumbnail_pack_entries \
                 JOIN thumbnail_packs ON thumbnail_packs.id = thumbnail_pack_entries.pack_id \
                 WHERE thumbnail_packs.deleted_at IS NULL AND thumbnail_packs.space_id = ?) \
                 AND assets.id NOT IN ({COPIES_BEING_UNDONE}) \
                 ORDER BY assets.taken_local DESC NULLS LAST, assets.created_at DESC, assets.id DESC LIMIT ?",
                BlobRefModel::select_columns("blob_refs")
            );
            let mut statement = conn.prepare(&sql)?;
            let rows = statement.query_map(rusqlite::params![space_id, space_id, (limit * 2).max(1)], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                    read_column::<DateTime<Utc>>(row, 4)?,
                    BlobRefModel::from_row_at(row, 5)?,
                ))
            })?;
            let rows = rows.collect::<rusqlite::Result<Vec<_>>>()?;
            let models: Vec<BlobRefModel> = rows.iter().map(|row| row.5.clone()).collect();
            let refs = blob_refs_by_id(conn, &models)?;

            // Pick the smallest thumbnail per asset (preferring 256px micro over legacy 1024px).
            let mut chosen: HashMap<String, (i64, UnpackedThumbnailCandidate)> = HashMap::new();
            let mut order: Vec<String> = Vec::new();
            for (asset_id, taken_local, width, height, created_at, model) in rows {
                let Some(blob) = refs.get(&model.id).cloned() else {
                    continue;
                };
                let side = match width.unwrap_or(0).max(height.unwrap_or(0)) {
                    0 => 999_999,
                    side => side,
                };
                let candidate = UnpackedThumbnailCandidate {
                    asset_id: asset_id.clone(),
                    taken_local,
                    thumb_blob_ref: blob,
                    width,
                    height,
                    created_at,
                };
                match chosen.get(&asset_id) {
                    None => {
                        if order.len() as i64 >= limit {
                            continue;
                        }
                        order.push(asset_id.clone());
                        chosen.insert(asset_id, (side, candidate));
                    }
                    Some((existing, _)) if side < *existing => {
                        chosen.insert(asset_id, (side, candidate));
                    }
                    Some(_) => {}
                }
            }
            Ok(order
                .into_iter()
                .filter_map(|asset_id| chosen.remove(&asset_id).map(|item| item.1))
                .collect())
        })
    }

    pub fn has_any_pack_sync(&self) -> Result<bool, DbError> {
        self.db.with_conn(|conn| {
            let count: i64 = conn.query_row(
                "SELECT count(*) FROM thumbnail_packs WHERE deleted_at IS NULL",
                [],
                |row| row.get(0),
            )?;
            Ok(count > 0)
        })
    }

    pub fn save_pack_sync(&self, pack: &SavePack) -> Result<(), DbError> {
        self.db.transaction(|session| {
            merge_blob_ref(session, &pack.blob_ref, pack.created_at)?;
            session.insert_model(&ThumbnailPackModel {
                id: pack.pack_id.clone(),
                blob_ref_id: Some(pack.blob_ref.id.clone()),
                min_taken_local: pack.min_taken_local.clone(),
                max_taken_local: pack.max_taken_local.clone(),
                entry_count: pack.entries.len() as i64,
                created_at: pack.created_at,
                deleted_at: None,
                space_id: pack.blob_ref.space_id.clone(),
            })?;
            for item in &pack.entries {
                session.insert_model(&entry_model(&pack.pack_id, item, pack.payload_offset))?;
            }
            Ok(())
        })
    }

    pub fn populate_offsets_sync(
        &self,
        pack_id: &str,
        entries: &[PackIndexEntry],
        payload_offset: i64,
    ) -> Result<(), DbError> {
        self.db.transaction(|session| {
            let sql = format!(
                "{} WHERE thumbnail_pack_entries.pack_id = ?",
                ThumbnailPackEntryModel::select_sql()
            );
            let existing: HashMap<String, ThumbnailPackEntryModel> =
                query_models::<ThumbnailPackEntryModel>(session.conn(), &sql, &[Value::Text(pack_id.to_string())])?
                    .into_iter()
                    .map(|row| (row.asset_id.clone(), row))
                    .collect();
            for item in entries {
                let model = entry_model(pack_id, item, payload_offset);
                if existing.contains_key(&item.asset_id) {
                    session.merge_model(&model)?;
                } else {
                    session.insert_model(&model)?;
                }
            }
            Ok(())
        })
    }

    pub fn newest_packs_sync(&self, limit: i64) -> Result<Vec<PackPrefetchCandidate>, DbError> {
        self.db.with_conn(|conn| {
            let pack_columns = ThumbnailPackModel::COLUMNS.len();
            let sql = format!(
                "SELECT {}, {} FROM thumbnail_packs JOIN blob_refs ON blob_refs.id = thumbnail_packs.blob_ref_id \
                 WHERE thumbnail_packs.deleted_at IS NULL AND blob_refs.space_id = thumbnail_packs.space_id \
                 ORDER BY thumbnail_packs.max_taken_local DESC NULLS LAST, thumbnail_packs.created_at DESC, \
                 thumbnail_packs.id DESC LIMIT ?",
                ThumbnailPackModel::select_columns("thumbnail_packs"),
                BlobRefModel::select_columns("blob_refs"),
            );
            let mut statement = conn.prepare(&sql)?;
            let rows = statement.query_map([limit.max(1)], |row| {
                Ok((
                    ThumbnailPackModel::from_row_at(row, 0)?,
                    BlobRefModel::from_row_at(row, pack_columns)?,
                ))
            })?;
            let rows = rows.collect::<rusqlite::Result<Vec<_>>>()?;
            let models: Vec<BlobRefModel> = rows.iter().map(|row| row.1.clone()).collect();
            let refs = blob_refs_by_id(conn, &models)?;
            Ok(rows
                .into_iter()
                .filter_map(|(pack, blob_model)| {
                    Some(PackPrefetchCandidate {
                        pack_id: pack.id,
                        blob_ref: refs.get(&blob_model.id)?.clone(),
                        size_bytes: blob_model.size_bytes,
                    })
                })
                .collect())
        })
    }
}

#[async_trait]
impl ThumbnailPackCatalogPort for SQLiteThumbnailPackCatalog {
    async fn lookup_for_asset(&self, asset_id: &str) -> Result<Option<PackLookup>, DomainError> {
        Ok(self.lookup_for_asset_sync(asset_id)?)
    }

    async fn unpacked_candidates(
        &self,
        limit: i64,
        space_id: &str,
    ) -> Result<Vec<UnpackedThumbnailCandidate>, DomainError> {
        Ok(self.unpacked_candidates_sync(limit, space_id)?)
    }

    async fn has_any_pack(&self) -> Result<bool, DomainError> {
        Ok(self.has_any_pack_sync()?)
    }

    async fn save_pack(&self, pack: &SavePack) -> Result<(), DomainError> {
        Ok(self.save_pack_sync(pack)?)
    }

    async fn populate_offsets(
        &self,
        pack_id: &str,
        entries: &[PackIndexEntry],
        payload_offset: i64,
    ) -> Result<(), DomainError> {
        Ok(self.populate_offsets_sync(pack_id, entries, payload_offset)?)
    }

    async fn newest_packs(&self, limit: i64) -> Result<Vec<PackPrefetchCandidate>, DomainError> {
        Ok(self.newest_packs_sync(limit)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::test_support::{SHA, make_asset, migrated_database, now};
    use crate::repositories::assets::SQLiteAssetRepository;
    use bento_domain::assets::{AssetKind, AssetMode};
    use bento_domain::security::{EncryptionMetadata, EncryptionMode};
    use bento_domain::spaces::PERSONAL_SPACE_ID;
    use bento_domain::storage::{BlobKind, BlobRef, StorageBackend};
    use bento_ports::repositories::AssetRepositoryPort;

    fn blob(id: &str, kind: BlobKind, asset_id: Option<&str>) -> BlobRef {
        BlobRef {
            id: id.into(),
            asset_id: asset_id.map(str::to_string),
            backend: StorageBackend::Local,
            kind,
            object_key: format!("{id}.bin"),
            size_bytes: 42,
            sha256: None,
            chat_id: None,
            message_id: None,
            file_id: None,
            file_unique_id: None,
            encryption: EncryptionMetadata {
                mode: EncryptionMode::None,
                key_id: None,
                nonce: None,
                tag: None,
                key_epoch: None,
                format_version: 1,
                cipher_header_sha256: None,
            },
            parts: vec![],
            space_id: PERSONAL_SPACE_ID.into(),
        }
    }

    #[tokio::test]
    async fn packs_cover_thumbnails_and_are_found_by_asset() {
        let (_dir, db) = migrated_database();
        let assets = SQLiteAssetRepository::new(db.clone());
        assets
            .add(&make_asset("asset_1", SHA, None, AssetKind::Image, AssetMode::Photos))
            .await
            .unwrap();
        let catalog = SQLiteThumbnailPackCatalog::new(db.clone());
        db.transaction(|session| {
            merge_blob_ref(session, &blob("thumb_1", BlobKind::Thumbnail, Some("asset_1")), now())?;
            session.execute(
                "INSERT INTO thumbnails (id, asset_id, blob_ref_id, width, height, created_at) VALUES ('t', 'asset_1', 'thumb_1', 256, 256, ?1)",
                [crate::db::models::format_datetime(&now())],
            )?;
            Ok(())
        })
        .unwrap();
        assert!(!catalog.has_any_pack().await.unwrap());
        let candidates = catalog.unpacked_candidates(500, PERSONAL_SPACE_ID).await.unwrap();
        assert_eq!(
            candidates.iter().map(|item| item.asset_id.as_str()).collect::<Vec<_>>(),
            vec!["asset_1"]
        );

        // A copy between spaces whose undo is under way goes into no pack.
        let undoing = |undone_at: &str| {
            let sql = format!(
                "INSERT OR REPLACE INTO space_transfers (id, mode, source_space_id, target_space_id, created_at, updated_at, \
                 undone_at) VALUES ('xfer_1', 'copy', 'spc_a', 'personal', '2026-01-01', '2026-01-01', {undone_at}); \
                 INSERT OR REPLACE INTO space_transfer_items (transfer_id, idx, source_asset_id, copy_asset_id, created, status) \
                 VALUES ('xfer_1', 0, 'asset_0', 'asset_1', 1, 'done')"
            );
            db.with_conn(|conn| Ok(conn.execute_batch(&sql)?)).unwrap();
        };
        undoing("'2026-01-01'");
        assert!(
            catalog
                .unpacked_candidates(500, PERSONAL_SPACE_ID)
                .await
                .unwrap()
                .is_empty()
        );
        undoing("NULL");
        assert_eq!(
            catalog.unpacked_candidates(500, PERSONAL_SPACE_ID).await.unwrap().len(),
            1
        );

        let entry = PackIndexEntry {
            asset_id: "asset_1".into(),
            width: 256,
            height: 256,
            fmt: PackFormat::from_label(Some("webp")),
            offset: 0,
            length: 100,
        };
        let pack = SavePack {
            pack_id: "pack_1".into(),
            blob_ref: blob("pack_blob", BlobKind::ThumbnailPack, None),
            min_taken_local: None,
            max_taken_local: None,
            entries: vec![entry.clone()],
            payload_offset: 64,
            created_at: now(),
        };
        catalog.save_pack(&pack).await.unwrap();
        assert!(catalog.has_any_pack().await.unwrap());
        assert!(
            catalog
                .unpacked_candidates(500, PERSONAL_SPACE_ID)
                .await
                .unwrap()
                .is_empty()
        );
        let lookup = catalog.lookup_for_asset("asset_1").await.unwrap().unwrap();
        assert_eq!(lookup.pack_id, "pack_1");
        assert_eq!(lookup.payload_offset, Some(64));
        assert_eq!(lookup.blob_ref.id, "pack_blob");

        catalog
            .populate_offsets("pack_1", &[PackIndexEntry { length: 120, ..entry }], 80)
            .await
            .unwrap();
        let lookup = catalog.lookup_for_asset("asset_1").await.unwrap().unwrap();
        assert_eq!((lookup.payload_offset, lookup.byte_length), (Some(80), Some(120)));
        let newest = catalog.newest_packs(4).await.unwrap();
        assert_eq!(newest.len(), 1);
        assert_eq!(newest[0].size_bytes, 42);
    }
    #[tokio::test]
    async fn a_pack_never_shows_on_an_item_of_another_space() {
        let (_dir, db) = migrated_database();
        SQLiteAssetRepository::new(db.clone())
            .add(&make_asset("asset_1", SHA, None, AssetKind::Image, AssetMode::Photos))
            .await
            .unwrap();
        let catalog = SQLiteThumbnailPackCatalog::new(db.clone());
        let entry = PackIndexEntry {
            asset_id: "asset_1".into(),
            width: 256,
            height: 256,
            fmt: PackFormat::from_label(Some("webp")),
            offset: 0,
            length: 100,
        };
        for id in ["mine", "theirs"] {
            let pack = SavePack {
                pack_id: format!("pack_{id}"),
                blob_ref: blob(&format!("blob_{id}"), BlobKind::ThumbnailPack, None),
                min_taken_local: None,
                max_taken_local: None,
                entries: vec![entry.clone()],
                payload_offset: 64,
                created_at: now(),
            };
            catalog.save_pack(&pack).await.unwrap();
        }
        // The newest pack that lists the item came from a shared space.
        let exec = |sql: &str| db.with_conn(|conn| Ok(conn.execute_batch(sql)?)).unwrap();
        exec(
            "UPDATE thumbnail_packs SET space_id = 'spc_a', created_at = '2099-01-01 00:00:00.000000' \
             WHERE id = 'pack_theirs'; \
             UPDATE blob_refs SET space_id = 'spc_a', backend = 'telegram' WHERE id = 'blob_theirs';",
        );
        let lookup = catalog.lookup_for_asset("asset_1").await.unwrap().unwrap();
        assert_eq!(lookup.pack_id, "pack_mine");

        // A newer version's encryption: that pack is passed over, and nothing fails.
        exec("UPDATE blob_refs SET encryption_mode = 'later' WHERE id = 'blob_mine'");
        assert_eq!(catalog.lookup_for_asset("asset_1").await.unwrap(), None);
        assert_eq!(catalog.newest_packs(4).await.unwrap().len(), 1);
    }
}

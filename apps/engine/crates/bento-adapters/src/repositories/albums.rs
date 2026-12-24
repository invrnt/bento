use std::collections::BTreeSet;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension};

use bento_domain::errors::DomainError;
use bento_domain::photos::Album;
use bento_domain::spaces::SpaceScope;
use bento_ports::repositories::AlbumRepositoryPort;

use crate::db::engine::{Database, DbError, Session};
use crate::db::models::{AlbumAssetModel, AlbumModel, Model, query_model, query_models};
use crate::repositories::ids::new_id;
use crate::repositories::mappers::{ALBUM_UNMAPPED, album_from_model, album_to_model};
use crate::repositories::pagination::decode_offset_cursor;
use crate::repositories::space_filter::by_space;

#[derive(Clone)]
pub struct SQLiteAlbumRepository {
    db: Database,
}

impl SQLiteAlbumRepository {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub fn get_sync(&self, album_id: &str) -> Result<Option<Album>, DbError> {
        self.db.with_conn(|conn| {
            let sql = format!(
                "{} WHERE albums.id = ? AND albums.deleted_at IS NULL",
                AlbumModel::select_sql()
            );
            let Some(model) = query_model::<AlbumModel>(conn, &sql, &[Value::Text(album_id.to_string())])? else {
                return Ok(None);
            };
            let ids = album_asset_ids(conn, album_id)?;
            Ok(Some(album_from_model(&model, ids)))
        })
    }

    pub fn space_of_sync(&self, album_id: &str) -> Result<Option<String>, DbError> {
        self.db.with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT space_id FROM albums WHERE id = ? AND deleted_at IS NULL",
                    [album_id],
                    |row| row.get(0),
                )
                .optional()?)
        })
    }

    pub fn add_sync(&self, album: &Album) -> Result<(), DbError> {
        self.db.transaction(|session| {
            session.insert_model(&album_to_model(album))?;
            replace_album_assets(session, album)
        })
    }

    pub fn save_sync(&self, album: &Album) -> Result<(), DbError> {
        self.db.transaction(|session| {
            session.merge_model_without(&album_to_model(album), ALBUM_UNMAPPED)?;
            replace_album_assets(session, album)
        })
    }

    /// Inserts the pairs that are missing, one captured insert each; the album row and its other members are not
    /// written. None when the album is missing or deleted.
    pub fn add_assets_sync(
        &self,
        album_id: &str,
        asset_ids: &[String],
        at: DateTime<Utc>,
    ) -> Result<Option<usize>, DbError> {
        self.db.transaction(|session| {
            let live: Option<i64> = session
                .conn()
                .query_row(
                    "SELECT 1 FROM albums WHERE id = ? AND deleted_at IS NULL",
                    [album_id],
                    |row| row.get(0),
                )
                .optional()?;
            if live.is_none() {
                return Ok(None);
            }
            let mut added = 0;
            let mut seen = BTreeSet::new();
            for asset_id in asset_ids {
                if !seen.insert(asset_id.as_str()) {
                    continue;
                }
                let present: Option<i64> = session
                    .conn()
                    .query_row(
                        "SELECT 1 FROM album_assets WHERE album_id = ? AND asset_id = ?",
                        [album_id, asset_id.as_str()],
                        |row| row.get(0),
                    )
                    .optional()?;
                if present.is_some() {
                    continue;
                }
                session.insert_model(&AlbumAssetModel {
                    album_id: album_id.to_string(),
                    asset_id: asset_id.clone(),
                    created_at: at,
                })?;
                added += 1;
            }
            Ok(Some(added))
        })
    }

    pub fn list_sync(
        &self,
        cursor: Option<&str>,
        limit: i64,
        scope: &SpaceScope,
    ) -> Result<(Vec<Album>, Option<String>), DbError> {
        let (hint, space) = by_space("albums", scope);
        let offset = decode_offset_cursor(cursor);
        self.db.with_conn(|conn| {
            let sql = format!(
                "{}{hint} WHERE albums.deleted_at IS NULL AND {space} \
                 ORDER BY albums.updated_at DESC, albums.id DESC LIMIT ? OFFSET ?",
                AlbumModel::select_sql()
            );
            let models = query_models::<AlbumModel>(conn, &sql, &[Value::Integer(limit + 1), Value::Integer(offset)])?;
            let mut albums = Vec::new();
            for model in models.iter().take(limit.max(0) as usize) {
                albums.push(album_from_model(model, album_asset_ids(conn, &model.id)?));
            }
            let next_cursor = if models.len() as i64 > limit {
                Some((offset + limit).to_string())
            } else {
                None
            };
            Ok((albums, next_cursor))
        })
    }
}

fn album_asset_ids(conn: &Connection, album_id: &str) -> Result<BTreeSet<String>, DbError> {
    let mut statement = conn.prepare("SELECT asset_id FROM album_assets WHERE album_id = ?")?;
    let rows = statement.query_map([album_id], |row| row.get::<_, String>(0))?;
    Ok(rows.collect::<rusqlite::Result<BTreeSet<String>>>()?)
}

/// Write the album row before its items, or the `album_assets` foreign key fails.
fn replace_album_assets(session: &mut Session<'_>, album: &Album) -> Result<(), DbError> {
    session.delete_where(AlbumAssetModel::TABLE, "album_id = ?", &[Value::Text(album.id.clone())])?;
    for asset_id in &album.asset_ids {
        session.insert_model(&AlbumAssetModel {
            album_id: album.id.clone(),
            asset_id: asset_id.clone(),
            created_at: album.updated_at,
        })?;
    }
    Ok(())
}

#[async_trait]
impl AlbumRepositoryPort for SQLiteAlbumRepository {
    async fn next_id(&self) -> Result<String, DomainError> {
        Ok(new_id("album"))
    }

    async fn get(&self, album_id: &str) -> Result<Option<Album>, DomainError> {
        Ok(self.get_sync(album_id)?)
    }

    async fn space_of(&self, album_id: &str) -> Result<Option<String>, DomainError> {
        Ok(self.space_of_sync(album_id)?)
    }

    async fn add(&self, album: &Album) -> Result<(), DomainError> {
        Ok(self.add_sync(album)?)
    }

    async fn save(&self, album: &Album) -> Result<(), DomainError> {
        Ok(self.save_sync(album)?)
    }

    async fn list(
        &self,
        cursor: Option<&str>,
        limit: i64,
        scope: &SpaceScope,
    ) -> Result<(Vec<Album>, Option<String>), DomainError> {
        Ok(self.list_sync(cursor, limit, scope)?)
    }

    async fn add_assets(
        &self,
        album_id: &str,
        asset_ids: &[String],
        at: DateTime<Utc>,
    ) -> Result<Option<usize>, DomainError> {
        Ok(self.add_assets_sync(album_id, asset_ids, at)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::test_support::{SHA, make_asset, migrated_database, now};
    use crate::repositories::assets::SQLiteAssetRepository;
    use bento_domain::assets::{AssetKind, AssetMode};
    use bento_domain::spaces::PERSONAL_SPACE_ID;
    use bento_ports::repositories::AssetRepositoryPort;

    fn album(id: &str, title: &str, ids: &[&str]) -> Album {
        Album {
            id: id.into(),
            title: title.into(),
            asset_ids: ids.iter().map(|id| id.to_string()).collect(),
            created_at: now(),
            updated_at: now(),
            deleted_at: None,
            cover_asset_id: None,
            space_id: PERSONAL_SPACE_ID.into(),
        }
    }

    #[tokio::test]
    async fn album_repository_crud_and_membership() {
        let (_dir, db) = migrated_database();
        let assets = SQLiteAssetRepository::new(db.clone());
        let albums = SQLiteAlbumRepository::new(db);
        let asset = make_asset("asset_1", SHA, None, AssetKind::Pdf, AssetMode::Drive);
        assets.add(&asset).await.unwrap();
        let created = album("album_1", "Trips", &[]);
        albums.add(&created).await.unwrap();
        let updated = created.add_asset(&asset.id, now()).unwrap();
        albums.save(&updated).await.unwrap();

        assert_eq!(albums.get("album_1").await.unwrap(), Some(updated.clone()));
        let (listed, next) = albums.list(None, 50, &SpaceScope::default()).await.unwrap();
        assert_eq!(next, None);
        assert_eq!(listed, vec![updated.clone()]);

        albums.save(&updated.mark_deleted(now())).await.unwrap();
        assert_eq!(albums.get("album_1").await.unwrap(), None);
    }

    #[tokio::test]
    async fn album_repository_adds_an_album_created_with_items() {
        let (_dir, db) = migrated_database();
        let assets = SQLiteAssetRepository::new(db.clone());
        let albums = SQLiteAlbumRepository::new(db);
        assets
            .add(&make_asset(
                "asset_1",
                &"a".repeat(64),
                None,
                AssetKind::Pdf,
                AssetMode::Drive,
            ))
            .await
            .unwrap();
        assets
            .add(&make_asset(
                "asset_2",
                &"b".repeat(64),
                None,
                AssetKind::Pdf,
                AssetMode::Drive,
            ))
            .await
            .unwrap();
        let created = album("album_new", "Viaje", &["asset_1", "asset_2"]);
        albums.add(&created).await.unwrap();
        assert_eq!(albums.get("album_new").await.unwrap(), Some(created));

        let unsaved = album("album_saved", "Solo save", &["asset_1"]);
        albums.save(&unsaved).await.unwrap();
        assert_eq!(albums.get("album_saved").await.unwrap(), Some(unsaved));
    }
}

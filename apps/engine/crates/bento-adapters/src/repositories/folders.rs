use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension};

use bento_domain::drive::{DriveItem, DriveItemType, DriveSort, Folder, PinnedFolder, SortOrder, sort_drive_items};
use bento_domain::errors::DomainError;
use bento_domain::spaces::SpaceScope;
use bento_ports::repositories::{FolderRepositoryPort, ListItemsOptions};

use crate::db::engine::{Database, DbError};
use crate::db::models::{AssetModel, FolderModel, Model, query_model, query_models};
use crate::repositories::batching::{chunks, in_condition, parent_conditions};
use crate::repositories::ids::new_id;
use crate::repositories::mappers::{FOLDER_UNMAPPED, asset_from_model, folder_from_model, folder_to_model};
use crate::repositories::pagination::decode_offset_cursor;
use crate::repositories::space_filter::{by_space, in_scope, release_foreign_children};

#[derive(Clone)]
pub struct SQLiteFolderRepository {
    db: Database,
}

impl SQLiteFolderRepository {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub fn get_sync(&self, folder_id: &str) -> Result<Option<Folder>, DbError> {
        self.db.with_conn(|conn| {
            let sql = format!(
                "{} WHERE folders.id = ? AND folders.deleted_at IS NULL",
                FolderModel::select_sql()
            );
            Ok(
                query_model::<FolderModel>(conn, &sql, &[Value::Text(folder_id.to_string())])?
                    .as_ref()
                    .map(folder_from_model),
            )
        })
    }

    pub fn add_sync(&self, folder: &Folder) -> Result<(), DbError> {
        self.db.transaction(|session| {
            session.insert_model(&folder_to_model(folder))?;
            Ok(release_foreign_children(session.conn(), &folder.id, &folder.space_id)?)
        })
    }

    pub fn save_sync(&self, folder: &Folder) -> Result<(), DbError> {
        self.db.transaction(|session| {
            session.merge_model_without(&folder_to_model(folder), FOLDER_UNMAPPED)?;
            Ok(release_foreign_children(session.conn(), &folder.id, &folder.space_id)?)
        })
    }

    pub fn descendant_ids_sync(&self, folder_id: &str) -> Result<HashSet<String>, DbError> {
        self.db.with_conn(|conn| {
            let mut descendants = HashSet::new();
            let mut frontier = vec![folder_id.to_string()];
            while !frontier.is_empty() {
                let mut children = Vec::new();
                for chunk in chunks(&frontier) {
                    let (condition, params) = in_condition("parent_id", &chunk);
                    let mut statement = conn.prepare(&format!(
                        "SELECT id FROM folders WHERE {condition} AND deleted_at IS NULL"
                    ))?;
                    let rows = statement
                        .query_map(rusqlite::params_from_iter(params.iter()), |row| row.get::<_, String>(0))?;
                    for row in rows {
                        children.push(row?);
                    }
                }
                let new_children: Vec<String> = children
                    .into_iter()
                    .filter(|child| !descendants.contains(child))
                    .collect();
                descendants.extend(new_children.iter().cloned());
                frontier = new_children;
            }
            Ok(descendants)
        })
    }

    pub fn get_many(&self, folder_ids: &[String]) -> Result<HashMap<String, Folder>, DbError> {
        self.db.with_conn(|conn| {
            let mut found = HashMap::new();
            for chunk in chunks(folder_ids) {
                let (condition, params) = in_condition("folders.id", &chunk);
                let sql = format!(
                    "{} WHERE {condition} AND folders.deleted_at IS NULL",
                    FolderModel::select_sql()
                );
                for model in query_models::<FolderModel>(conn, &sql, &params)? {
                    found.insert(model.id.clone(), folder_from_model(&model));
                }
            }
            Ok(found)
        })
    }

    pub fn list_children(&self, parent_ids: &[Option<String>], scope: &SpaceScope) -> Result<Vec<Folder>, DbError> {
        let space = in_scope("folders", "folders", scope);
        self.db.with_conn(|conn| {
            let mut children = Vec::new();
            for (condition, params) in parent_conditions("folders.parent_id", parent_ids) {
                let sql = format!(
                    "{} WHERE {condition} AND folders.deleted_at IS NULL AND {space} \
                     ORDER BY folders.parent_id, folders.id",
                    FolderModel::select_sql()
                );
                children.extend(
                    query_models::<FolderModel>(conn, &sql, &params)?
                        .iter()
                        .map(folder_from_model),
                );
            }
            Ok(children)
        })
    }

    pub fn ids_with_children(&self, folder_ids: &[String], include_assets: bool) -> Result<HashSet<String>, DbError> {
        self.db.with_conn(|conn| {
            let mut found = HashSet::new();
            for chunk in chunks(folder_ids) {
                let mut queries = vec![("folders", "parent_id")];
                if include_assets {
                    queries.push(("assets", "folder_id"));
                }
                for (table, column) in queries {
                    let (condition, params) = in_condition(column, &chunk);
                    let mut statement = conn.prepare(&format!(
                        "SELECT DISTINCT {column} FROM {table} WHERE {condition} AND deleted_at IS NULL"
                    ))?;
                    let rows = statement.query_map(rusqlite::params_from_iter(params.iter()), |row| {
                        row.get::<_, Option<String>>(0)
                    })?;
                    for row in rows {
                        if let Some(parent_id) = row? {
                            found.insert(parent_id);
                        }
                    }
                }
            }
            Ok(found)
        })
    }

    /// Highest pin position of any folder of `space_id`, trashed ones included (a restore brings their pin back).
    pub fn max_pin_position_sync(&self, space_id: &str) -> Result<Option<f64>, DbError> {
        let space = in_scope("folders", "folders", &SpaceScope::one(space_id));
        self.db.with_conn(|conn| {
            let sql = format!("SELECT max(pin_position) FROM folders WHERE {space}");
            Ok(conn.query_row(&sql, [], |row| row.get::<_, Option<f64>>(0))?)
        })
    }

    /// Live pinned folders by `pin_position` (ties by id) with their live direct child counts.
    pub fn list_pinned_sync(&self, scope: &SpaceScope) -> Result<Vec<PinnedFolder>, DbError> {
        let space = in_scope("folders", "folders", scope);
        self.db.with_conn(|conn| {
            let sql = format!(
                "{} WHERE folders.pin_position IS NOT NULL AND folders.deleted_at IS NULL AND {space} \
                 ORDER BY folders.pin_position, folders.id",
                FolderModel::select_sql()
            );
            let models = query_models::<FolderModel>(conn, &sql, &[])?;
            let ids: Vec<String> = models.iter().map(|model| model.id.clone()).collect();
            let counts = child_counts(conn, &ids)?;
            Ok(models
                .iter()
                .map(|model| PinnedFolder {
                    folder: folder_from_model(model),
                    item_count: counts.get(&model.id).copied().unwrap_or(0),
                })
                .collect())
        })
    }

    pub fn list_items_sync(
        &self,
        folder_id: Option<&str>,
        options: &ListItemsOptions,
    ) -> Result<(Vec<DriveItem>, Option<String>), DbError> {
        let offset = decode_offset_cursor(options.cursor.as_deref());
        let limit = options.limit;
        let (folders_sql, assets_sql, params) = children_sql(folder_id, &options.scope);
        let (folder_models, asset_models, counts) = self.db.with_conn(|conn| {
            let folders = query_models::<FolderModel>(conn, &folders_sql, &params)?;
            let assets = query_models::<AssetModel>(conn, &assets_sql, &params)?;
            let ids: Vec<String> = folders.iter().map(|model| model.id.clone()).collect();
            let counts = child_counts(conn, &ids)?;
            Ok((folders, assets, counts))
        })?;

        let mut items: Vec<DriveItem> = folder_models
            .iter()
            .map(folder_from_model)
            .map(|folder| DriveItem {
                type_: DriveItemType::Folder,
                id: folder.id.clone(),
                name: folder.name.clone(),
                updated_at: folder.updated_at,
                asset: None,
                item_count: Some(counts.get(&folder.id).copied().unwrap_or(0)),
                folder: Some(folder),
            })
            .collect();
        for model in &asset_models {
            let asset = asset_from_model(model)?;
            items.push(DriveItem {
                type_: DriveItemType::Asset,
                id: asset.id.clone(),
                name: asset.filename.clone(),
                updated_at: asset.updated_at,
                asset: Some(asset),
                folder: None,
                item_count: None,
            });
        }
        let items = sort_drive_items(&items, options.sort, options.order);
        let start = (offset.max(0) as usize).min(items.len());
        let end = (start + limit.max(0) as usize).min(items.len());
        let next_cursor = if items.len() as i64 > offset + limit {
            Some((offset + limit).to_string())
        } else {
            None
        };
        Ok((items[start..end].to_vec(), next_cursor))
    }
}

/// `(folders, assets, params)`: the live children of a folder, or of the root of the scope's spaces.
fn children_sql(folder_id: Option<&str>, scope: &SpaceScope) -> (String, String, Vec<Value>) {
    // The root of a space has no parent to look up, so it is read through the space.
    let children = |select: String, table: &str, parent: &str| {
        let (hint, space, wanted) = match folder_id {
            None => {
                let (hint, space) = by_space(table, scope);
                (hint, space, "IS NULL")
            }
            Some(_) => (String::new(), in_scope(table, table, scope), "= ?"),
        };
        format!("{select}{hint} WHERE {table}.{parent} {wanted} AND {table}.deleted_at IS NULL AND {space}")
    };
    (
        children(FolderModel::select_sql(), "folders", "parent_id"),
        children(AssetModel::select_sql(), "assets", "folder_id"),
        folder_id.map(|id| Value::Text(id.to_string())).into_iter().collect(),
    )
}

fn child_counts(conn: &Connection, folder_ids: &[String]) -> Result<HashMap<String, i64>, DbError> {
    let mut counts: HashMap<String, i64> = HashMap::new();
    for chunk in chunks(folder_ids) {
        for (table, column) in [("folders", "parent_id"), ("assets", "folder_id")] {
            let (condition, params) = in_condition(column, &chunk);
            let mut statement = conn.prepare(&format!(
                "SELECT {column}, count(*) FROM {table} WHERE {condition} AND deleted_at IS NULL GROUP BY {column}"
            ))?;
            let rows = statement.query_map(rusqlite::params_from_iter(params.iter()), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?;
            for row in rows {
                let (parent_id, count) = row?;
                *counts.entry(parent_id).or_insert(0) += count;
            }
        }
    }
    Ok(counts)
}

#[async_trait]
impl FolderRepositoryPort for SQLiteFolderRepository {
    async fn next_id(&self) -> Result<String, DomainError> {
        Ok(new_id("folder"))
    }

    async fn get(&self, folder_id: &str) -> Result<Option<Folder>, DomainError> {
        Ok(self.get_sync(folder_id)?)
    }

    async fn space_of(&self, folder_id: &str) -> Result<Option<String>, DomainError> {
        Ok(self.db.with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT space_id FROM folders WHERE id = ?1 UNION ALL \
                     SELECT space_id FROM sync_purged WHERE entity = 'folder' AND entity_id = ?1 LIMIT 1",
                    [folder_id],
                    |row| row.get(0),
                )
                .optional()?)
        })?)
    }

    async fn add(&self, folder: &Folder) -> Result<(), DomainError> {
        Ok(self.add_sync(folder)?)
    }

    async fn save(&self, folder: &Folder) -> Result<(), DomainError> {
        Ok(self.save_sync(folder)?)
    }

    async fn descendant_ids(&self, folder_id: &str) -> Result<HashSet<String>, DomainError> {
        Ok(self.descendant_ids_sync(folder_id)?)
    }

    async fn list_items(
        &self,
        folder_id: Option<&str>,
        options: ListItemsOptions,
    ) -> Result<(Vec<DriveItem>, Option<String>), DomainError> {
        Ok(self.list_items_sync(folder_id, &options)?)
    }
}

#[async_trait]
impl bento_ports::repositories::PinnedFolderRepositoryPort for SQLiteFolderRepository {
    async fn get(&self, folder_id: &str) -> Result<Option<Folder>, DomainError> {
        Ok(self.get_sync(folder_id)?)
    }

    async fn save(&self, folder: &Folder) -> Result<(), DomainError> {
        Ok(self.save_sync(folder)?)
    }

    async fn max_pin_position(&self, space_id: &str) -> Result<Option<f64>, DomainError> {
        Ok(self.max_pin_position_sync(space_id)?)
    }

    async fn list_pinned(&self, scope: &SpaceScope) -> Result<Vec<PinnedFolder>, DomainError> {
        Ok(self.list_pinned_sync(scope)?)
    }
}

#[async_trait]
impl bento_ports::drive_paths::FolderTreeQueryPort for SQLiteFolderRepository {
    async fn get_many(&self, folder_ids: &[String]) -> Result<HashMap<String, Folder>, DomainError> {
        Ok(SQLiteFolderRepository::get_many(self, folder_ids)?)
    }

    async fn list_children(
        &self,
        parent_ids: &[Option<String>],
        scope: &SpaceScope,
    ) -> Result<Vec<Folder>, DomainError> {
        Ok(SQLiteFolderRepository::list_children(self, parent_ids, scope)?)
    }

    async fn ids_with_children(
        &self,
        folder_ids: &[String],
        include_assets: bool,
    ) -> Result<HashSet<String>, DomainError> {
        Ok(SQLiteFolderRepository::ids_with_children(
            self,
            folder_ids,
            include_assets,
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::test_support::{SHA, make_asset, migrated_database, now, query_plan};
    use crate::repositories::assets::SQLiteAssetRepository;
    use bento_domain::assets::{AssetKind, AssetMode};
    use bento_domain::spaces::PERSONAL_SPACE_ID;
    use bento_ports::repositories::AssetRepositoryPort;

    fn folder(id: &str, parent_id: Option<&str>) -> Folder {
        Folder {
            id: id.into(),
            name: id.into(),
            parent_id: parent_id.map(str::to_string),
            created_at: now(),
            updated_at: now(),
            deleted_at: None,
            space_id: PERSONAL_SPACE_ID.into(),
            pin_position: None,
        }
    }

    #[tokio::test]
    async fn folder_repository_persists_tree_for_cycle_checks() {
        let (_dir, db) = migrated_database();
        let folders = SQLiteFolderRepository::new(db);
        let root = folder("folder_root", None);
        let child = folder("folder_child", Some("folder_root"));
        let grandchild = folder("folder_grandchild", Some("folder_child"));
        for item in [&root, &child, &grandchild] {
            folders.add(item).await.unwrap();
        }
        assert_eq!(
            folders.descendant_ids("folder_root").await.unwrap(),
            HashSet::from(["folder_child".to_string(), "folder_grandchild".to_string()])
        );
        folders.save(&child.mark_deleted(now())).await.unwrap();
        assert_eq!(folders.get("folder_child").await.unwrap(), None);
        assert!(folders.descendant_ids("folder_root").await.unwrap().is_empty());
        assert_eq!(
            folders.list_children(&[None], &SpaceScope::default()).unwrap(),
            vec![root]
        );
    }

    #[tokio::test]
    async fn folder_list_items_combines_live_folders_and_assets() {
        let (_dir, db) = migrated_database();
        let folders = SQLiteFolderRepository::new(db.clone());
        let assets = SQLiteAssetRepository::new(db);
        folders.add(&folder("folder_root", None)).await.unwrap();
        let asset = make_asset("asset_1", SHA, Some("folder_root"), AssetKind::Pdf, AssetMode::Drive);
        assets.add(&asset).await.unwrap();

        let (items, next) = folders
            .list_items(Some("folder_root"), ListItemsOptions::default())
            .await
            .unwrap();
        assert_eq!(next, None);
        assert_eq!(
            items.iter().map(|item| item.id.as_str()).collect::<Vec<_>>(),
            vec!["asset_1"]
        );
        let (root_items, _) = folders.list_items(None, ListItemsOptions::default()).await.unwrap();
        assert_eq!(root_items[0].item_count, Some(1));
        assert_eq!(
            folders.ids_with_children(&["folder_root".to_string()], true).unwrap(),
            HashSet::from(["folder_root".to_string()])
        );
        assert!(
            folders
                .ids_with_children(&["folder_root".to_string()], false)
                .unwrap()
                .is_empty()
        );

        assets.save(&asset.mark_deleted(now())).await.unwrap();
        let (items, _) = folders
            .list_items(Some("folder_root"), ListItemsOptions::default())
            .await
            .unwrap();
        assert!(items.is_empty());
    }

    #[test]
    fn drive_listings_keep_their_index_in_every_space() {
        let (_dir, db) = migrated_database();
        let plans = |folder_id: Option<&str>, scope: &SpaceScope| {
            let (folders, assets, params) = children_sql(folder_id, scope);
            (query_plan(&db, &folders, &params), query_plan(&db, &assets, &params))
        };
        for scope in [SpaceScope::default(), SpaceScope::one("spc_a")] {
            let (folders, assets) = plans(Some("folder_a"), &scope);
            assert!(
                folders.contains("SEARCH folders USING INDEX ix_folders_parent_id"),
                "{folders}"
            );
            assert!(
                assets.contains("SEARCH assets USING INDEX ix_assets_folder_id"),
                "{assets}"
            );
        }
        let (folders, assets) = plans(None, &SpaceScope::default());
        assert!(folders.contains("SEARCH folders USING INDEX"), "{folders}");
        assert!(
            assets.contains("SEARCH assets USING INDEX ix_assets_folder_id"),
            "{assets}"
        );
        let (folders, assets) = plans(None, &SpaceScope::one("spc_a"));
        assert!(folders.contains("USING INDEX ix_folders_space_id"), "{folders}");
        assert!(assets.contains("USING INDEX ix_assets_space_id"), "{assets}");
    }

    #[tokio::test]
    async fn pinned_folders_list_live_ones_by_position_with_child_counts() {
        let (_dir, db) = migrated_database();
        let folders = SQLiteFolderRepository::new(db);
        assert_eq!(folders.max_pin_position_sync(PERSONAL_SPACE_ID).unwrap(), None);
        folders.add(&folder("folder_b", None).pin(2.0).unwrap()).await.unwrap();
        folders.add(&folder("folder_a", None).pin(2.0).unwrap()).await.unwrap();
        folders.add(&folder("folder_c", None).pin(0.5).unwrap()).await.unwrap();
        folders.add(&folder("folder_child", Some("folder_a"))).await.unwrap();
        let trashed = folder("folder_t", None).pin(9.0).unwrap().mark_deleted(now());
        folders.add(&trashed).await.unwrap();

        let pinned =
            bento_ports::repositories::PinnedFolderRepositoryPort::list_pinned(&folders, &SpaceScope::default())
                .await
                .unwrap();
        let listed: Vec<(&str, i64)> = pinned
            .iter()
            .map(|item| (item.folder.id.as_str(), item.item_count))
            .collect();
        assert_eq!(listed, vec![("folder_c", 0), ("folder_a", 1), ("folder_b", 0)]);
        assert_eq!(pinned[0].folder.pin_position, Some(0.5));
        // Trashed folders keep their pin, so they still count for the next position.
        assert_eq!(
            bento_ports::repositories::PinnedFolderRepositoryPort::max_pin_position(&folders, PERSONAL_SPACE_ID)
                .await
                .unwrap(),
            Some(9.0)
        );
        FolderRepositoryPort::save(&folders, &folder("folder_c", None))
            .await
            .unwrap();
        assert_eq!(folders.list_pinned_sync(&SpaceScope::default()).unwrap().len(), 2);
    }
}

#[cfg(test)]
#[path = "folders_batch_tests.rs"]
mod batch_tests;

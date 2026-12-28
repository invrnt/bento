//! SQLite side of the guided cleanup: candidates straight from `assets`, hashes in the device-local `asset_dhashes`
//! table (written with raw SQL, so sync change capture never sees them).

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rusqlite::types::Value;

use bento_domain::assets::{AssetKind, AssetMode, MediaSubtype};
use bento_domain::cleanup::CleanupCandidate;
use bento_domain::errors::DomainError;
use bento_domain::spaces::SpaceScope;
use bento_ports::cleanup::CleanupRepositoryPort;

use crate::db::engine::{Database, DbError};
use crate::db::models::format_datetime;
use crate::repositories::space_filter::by_space;

const CANDIDATE_COLUMNS: &str = "assets.id, asset_dhashes.dhash, assets.size_bytes, assets.width, assets.height, \
                                 assets.favorite, assets.taken_local";

#[derive(Clone)]
pub struct SQLiteCleanupRepository {
    db: Database,
}

impl SQLiteCleanupRepository {
    pub fn new(db: Database) -> Self {
        Self { db }
    }
}

fn text(value: &str) -> Value {
    Value::Text(value.to_string())
}

/// `FROM` and the conditions every review shares: live photo-mode assets of `scope`, with their hash row if any.
fn live_photos(scope: &SpaceScope) -> (String, Vec<String>, Vec<Value>) {
    let (hint, space) = by_space("assets", scope);
    (
        format!("assets{hint} LEFT JOIN asset_dhashes ON asset_dhashes.asset_id = assets.id"),
        vec!["assets.deleted_at IS NULL".into(), "assets.mode = ?".into(), space],
        vec![text(AssetMode::Photos.as_str())],
    )
}

/// Images that are not screenshots (those have their own review).
fn similar_conditions(conditions: &mut Vec<String>, params: &mut Vec<Value>) {
    conditions.push("assets.kind = ?".into());
    params.push(text(AssetKind::Image.as_str()));
    conditions.push("assets.media_subtype IS NOT ?".into());
    params.push(text(MediaSubtype::Screenshot.as_str()));
}

impl SQLiteCleanupRepository {
    async fn candidates(
        &self,
        from: String,
        conditions: Vec<String>,
        mut params: Vec<Value>,
        order: &'static str,
        limit: i64,
    ) -> Result<Vec<CleanupCandidate>, DomainError> {
        params.push(Value::Integer(limit.max(0)));
        let sql = format!(
            "SELECT {CANDIDATE_COLUMNS} FROM {from} WHERE {} ORDER BY {order} LIMIT ?",
            conditions.join(" AND ")
        );
        let rows = self
            .db
            .with_conn_async(move |conn| {
                let mut statement = conn.prepare(&sql)?;
                let rows = statement.query_map(rusqlite::params_from_iter(params.iter()), |row| {
                    Ok(CleanupCandidate {
                        asset_id: row.get(0)?,
                        dhash: row.get::<_, Option<i64>>(1)?.map(|hash| hash as u64),
                        size_bytes: row.get(2)?,
                        width: row.get(3)?,
                        height: row.get(4)?,
                        favorite: row.get::<_, Option<bool>>(5)?.unwrap_or(false),
                        taken_local: row.get(6)?,
                    })
                })?;
                Ok::<_, DbError>(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            })
            .await?;
        Ok(rows)
    }
}

#[async_trait]
impl CleanupRepositoryPort for SQLiteCleanupRepository {
    async fn photo_candidates(&self, scope: &SpaceScope, limit: i64) -> Result<Vec<CleanupCandidate>, DomainError> {
        let (from, mut conditions, mut params) = live_photos(scope);
        similar_conditions(&mut conditions, &mut params);
        self.candidates(
            from,
            conditions,
            params,
            "assets.taken_local DESC, assets.id DESC",
            limit,
        )
        .await
    }

    async fn screenshot_candidates(
        &self,
        scope: &SpaceScope,
        taken_before_local: &str,
        limit: i64,
    ) -> Result<Vec<CleanupCandidate>, DomainError> {
        let (from, mut conditions, mut params) = live_photos(scope);
        conditions.push("assets.media_subtype = ?".into());
        params.push(text(MediaSubtype::Screenshot.as_str()));
        conditions.push("assets.taken_local < ?".into());
        params.push(text(taken_before_local));
        self.candidates(
            from,
            conditions,
            params,
            "assets.taken_local DESC, assets.id DESC",
            limit,
        )
        .await
    }

    async fn video_candidates(&self, scope: &SpaceScope, limit: i64) -> Result<Vec<CleanupCandidate>, DomainError> {
        let (from, mut conditions, mut params) = live_photos(scope);
        conditions.push("assets.kind = ?".into());
        params.push(text(AssetKind::Video.as_str()));
        self.candidates(from, conditions, params, "assets.size_bytes DESC, assets.id ASC", limit)
            .await
    }

    async fn unhashed_photo_ids(&self, scope: &SpaceScope, limit: i64) -> Result<Vec<String>, DomainError> {
        let (from, mut conditions, mut params) = live_photos(scope);
        similar_conditions(&mut conditions, &mut params);
        conditions.push("asset_dhashes.asset_id IS NULL".into());
        params.push(Value::Integer(limit.max(0)));
        let sql = format!(
            "SELECT assets.id FROM {from} WHERE {} ORDER BY assets.taken_local DESC, assets.id DESC LIMIT ?",
            conditions.join(" AND ")
        );
        Ok(self
            .db
            .with_conn_async(move |conn| {
                let mut statement = conn.prepare(&sql)?;
                let rows =
                    statement.query_map(rusqlite::params_from_iter(params.iter()), |row| row.get::<_, String>(0))?;
                Ok::<_, DbError>(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            })
            .await?)
    }

    async fn count_unhashed_photos(&self, scope: &SpaceScope) -> Result<i64, DomainError> {
        let (from, mut conditions, mut params) = live_photos(scope);
        similar_conditions(&mut conditions, &mut params);
        conditions.push("asset_dhashes.asset_id IS NULL".into());
        let sql = format!("SELECT count(*) FROM {from} WHERE {}", conditions.join(" AND "));
        Ok(self
            .db
            .with_conn_async(move |conn| {
                Ok::<_, DbError>(conn.query_row(&sql, rusqlite::params_from_iter(params.iter()), |row| row.get(0))?)
            })
            .await?)
    }

    async fn save_dhashes(&self, hashes: &[(String, Option<u64>)], at: DateTime<Utc>) -> Result<(), DomainError> {
        let hashes = hashes.to_vec();
        let at = format_datetime(&at);
        self.db
            .with_conn_async(move |conn| {
                let transaction = conn.unchecked_transaction()?;
                {
                    // Only for assets that still exist: a hash never outlives its asset (ON DELETE CASCADE).
                    let mut statement = transaction.prepare(
                        "INSERT INTO asset_dhashes (asset_id, dhash, computed_at) SELECT id, ?, ? FROM assets \
                         WHERE id = ? ON CONFLICT (asset_id) DO UPDATE SET dhash = excluded.dhash, \
                         computed_at = excluded.computed_at",
                    )?;
                    for (asset_id, hash) in &hashes {
                        statement.execute(rusqlite::params![hash.map(|hash| hash as i64), at, asset_id])?;
                    }
                }
                transaction.commit()?;
                Ok::<_, DbError>(())
            })
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bento_domain::spaces::PERSONAL_SPACE_ID;

    const TS: &str = "2026-01-01 00:00:00.000000";

    fn database() -> (tempfile::TempDir, Database) {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path().join("bento.sqlite3")).unwrap();
        (dir, db)
    }

    #[allow(clippy::too_many_arguments)]
    fn insert(db: &Database, id: &str, kind: &str, subtype: Option<&str>, size: i64, taken: &str, space: &str) {
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO assets (id, kind, mode, filename, original_filename, mime_type, size_bytes, sha256, \
                 processing_state, created_at, updated_at, taken_local, media_subtype, width, height, space_id) \
                 VALUES (?, ?, 'photos', 'a.jpg', 'a.jpg', 'image/jpeg', ?, ?, 'indexed', ?, ?, ?, ?, 40, 30, ?)",
                rusqlite::params![id, kind, size, "a".repeat(64), TS, TS, taken, subtype, space],
            )?;
            Ok(())
        })
        .unwrap();
    }

    fn ids(candidates: &[CleanupCandidate]) -> Vec<&str> {
        candidates.iter().map(|candidate| candidate.asset_id.as_str()).collect()
    }

    #[tokio::test]
    async fn reviews_read_their_own_assets_and_hashes_stay_local() {
        let (_dir, db) = database();
        insert(
            &db,
            "p1",
            "image",
            Some("photo"),
            10,
            "2026-03-01T10:00:00",
            PERSONAL_SPACE_ID,
        );
        insert(&db, "p2", "image", None, 20, "2026-03-02T10:00:00", PERSONAL_SPACE_ID);
        insert(
            &db,
            "s_old",
            "image",
            Some("screenshot"),
            5,
            "2026-01-01T10:00:00",
            PERSONAL_SPACE_ID,
        );
        insert(
            &db,
            "s_new",
            "image",
            Some("screenshot"),
            5,
            "2026-06-01T10:00:00",
            PERSONAL_SPACE_ID,
        );
        insert(
            &db,
            "v_small",
            "video",
            Some("video"),
            100,
            "2026-02-01T10:00:00",
            PERSONAL_SPACE_ID,
        );
        insert(
            &db,
            "v_big",
            "video",
            Some("video"),
            900,
            "2026-02-02T10:00:00",
            PERSONAL_SPACE_ID,
        );
        insert(&db, "shared", "image", None, 10, "2026-03-03T10:00:00", "spc_a");
        db.with_conn(|conn| {
            conn.execute("UPDATE assets SET deleted_at = ? WHERE id = 'p1'", [TS])?;
            Ok(())
        })
        .unwrap();
        insert(&db, "p3", "image", None, 30, "2026-03-04T10:00:00", PERSONAL_SPACE_ID);
        let repo = SQLiteCleanupRepository::new(db.clone());
        let personal = SpaceScope::default();

        assert_eq!(
            ids(&repo.photo_candidates(&personal, 10).await.unwrap()),
            vec!["p3", "p2"]
        );
        assert_eq!(
            ids(&repo.photo_candidates(&SpaceScope::one("spc_a"), 10).await.unwrap()),
            vec!["shared"]
        );
        assert_eq!(
            ids(&repo
                .screenshot_candidates(&personal, "2026-05-01T00:00:00", 10)
                .await
                .unwrap()),
            vec!["s_old"]
        );
        assert_eq!(
            ids(&repo.video_candidates(&personal, 10).await.unwrap()),
            vec!["v_big", "v_small"]
        );
        assert_eq!(repo.unhashed_photo_ids(&personal, 1).await.unwrap(), vec!["p3"]);
        assert_eq!(repo.count_unhashed_photos(&personal).await.unwrap(), 2);

        let at = Utc::now();
        let big = u64::MAX - 5; // needs all 64 bits
        repo.save_dhashes(
            &[("p3".into(), Some(big)), ("p2".into(), None), ("gone".into(), Some(1))],
            at,
        )
        .await
        .unwrap();
        assert_eq!(repo.count_unhashed_photos(&personal).await.unwrap(), 0);
        let candidates = repo.photo_candidates(&personal, 10).await.unwrap();
        assert_eq!(candidates[0].dhash, Some(big));
        assert_eq!(candidates[1].dhash, None);
        assert_eq!(
            (candidates[0].width, candidates[0].height, candidates[0].size_bytes),
            (Some(40), Some(30), 30)
        );
        let rows: i64 = db
            .with_conn(|conn| Ok(conn.query_row("SELECT count(*) FROM asset_dhashes", [], |row| row.get(0))?))
            .unwrap();
        assert_eq!(rows, 2, "no row for an unknown asset");
        db.with_conn(|conn| {
            conn.execute("DELETE FROM assets WHERE id = 'p3'", [])?;
            Ok(())
        })
        .unwrap();
        let rows: i64 = db
            .with_conn(|conn| Ok(conn.query_row("SELECT count(*) FROM asset_dhashes", [], |row| row.get(0))?))
            .unwrap();
        assert_eq!(rows, 1, "a purged asset takes its hash with it");
    }
}

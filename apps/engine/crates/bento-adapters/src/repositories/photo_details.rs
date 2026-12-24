//! Batched per-item details for photo grids (`api/android-endpoints.md` §5): dimensions, remote state, and the
//! thumbnail chosen for a requested size. One query per kind of detail for a whole page, never per item.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use rusqlite::types::Value;

use bento_domain::backup::BackupFileState;
use bento_domain::jobs::{JobStatus, JobType};
use bento_domain::spaces::SpaceScope;
use bento_domain::storage::{BlobKind, BlobRef, StorageBackend};

use crate::db::engine::{Database, DbError};
use crate::db::models::{BlobRefModel, Model, read_column};
use crate::repositories::batching::{chunks, in_condition};
use crate::repositories::mappers::blob_refs_by_id;
use crate::repositories::space_filter::BLOB_OF_ITS_SPACE;
use crate::repositories::space_filter::in_scope;

const ACTIVE: [JobStatus; 3] = [JobStatus::Queued, JobStatus::Running, JobStatus::Retrying];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhotoItemDetails {
    pub width: Option<i64>,
    pub height: Option<i64>,
    /// `local_only | uploading | remote | failed`.
    pub remote_state: String,
    pub thumbnail_etag: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalOriginalState {
    /// The original is pinned in the cache ("Disponible sin conexión").
    pub offline_pinned: bool,
    /// The original can be opened without the network: never uploaded, cached, or still in its backup source
    /// (read from the catalog; the backup file is not stat'ed, so a moved source file still counts).
    pub locally_available: bool,
}

/// One `asset_sources` row with the device's current name (None when the device is unknown here).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceDetail {
    pub device_id: String,
    pub device_name: Option<String>,
    pub kind: String,
    pub label: Option<String>,
    pub added_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceDevice {
    pub id: String,
    pub name: Option<String>,
}

#[derive(Clone)]
pub struct SQLitePhotoDetails {
    db: Database,
}

fn text(value: &str) -> Value {
    Value::Text(value.to_string())
}

fn status_list(statuses: &[JobStatus]) -> String {
    statuses
        .iter()
        .map(|status| format!("'{}'", status.as_str()))
        .collect::<Vec<_>>()
        .join(", ")
}

impl SQLitePhotoDetails {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub fn details(&self, asset_ids: &[String]) -> Result<HashMap<String, PhotoItemDetails>, DbError> {
        if asset_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let mut largest: HashMap<String, (i64, Option<i64>, Option<i64>)> = HashMap::new();
        let mut thumb_ids: HashMap<String, Vec<String>> = HashMap::new();
        let mut remote: HashSet<String> = HashSet::new();
        let mut states: HashMap<String, String> = HashMap::new();
        let mut consider = |asset_id: &str, width: Option<i64>, height: Option<i64>| {
            let side = width.unwrap_or(0).max(height.unwrap_or(0));
            let current = largest.get(asset_id).map(|item| item.0).unwrap_or(-1);
            if side >= current {
                largest.insert(asset_id.to_string(), (side, width, height));
            }
        };
        self.db.with_conn(|conn| {
            for chunk in chunks(asset_ids) {
                let (condition, params) = in_condition("thumbnails.asset_id", &chunk);
                let mut statement = conn.prepare(&format!(
                    "SELECT thumbnails.asset_id, thumbnails.blob_ref_id, thumbnails.width, thumbnails.height, blob_refs.id \
                     FROM thumbnails LEFT OUTER JOIN blob_refs ON blob_refs.id = thumbnails.blob_ref_id WHERE {condition}"
                ))?;
                let rows = statement.query_map(rusqlite::params_from_iter(params.iter()), |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<i64>>(2)?,
                        row.get::<_, Option<i64>>(3)?,
                        row.get::<_, Option<String>>(4)?,
                    ))
                })?;
                for row in rows {
                    let (asset_id, blob_id, width, height, resolved) = row?;
                    consider(&asset_id, width, height);
                    if let (Some(blob_id), Some(_)) = (blob_id.filter(|id| !id.is_empty()), resolved) {
                        thumb_ids.entry(asset_id).or_default().push(blob_id);
                    }
                }

                let (condition, params) = in_condition("thumbnail_pack_entries.asset_id", &chunk);
                let mut statement = conn.prepare(&format!(
                    "SELECT thumbnail_pack_entries.asset_id, thumbnail_packs.id, thumbnail_pack_entries.width, \
                     thumbnail_pack_entries.height FROM thumbnail_pack_entries \
                     JOIN thumbnail_packs ON thumbnail_packs.id = thumbnail_pack_entries.pack_id \
                     JOIN blob_refs ON blob_refs.id = thumbnail_packs.blob_ref_id \
                     JOIN assets ON assets.id = thumbnail_pack_entries.asset_id \
                     WHERE {condition} AND thumbnail_packs.deleted_at IS NULL \
                     AND thumbnail_packs.space_id = assets.space_id"
                ))?;
                let rows = statement.query_map(rusqlite::params_from_iter(params.iter()), |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<i64>>(2)?, row.get::<_, Option<i64>>(3)?))
                })?;
                for row in rows {
                    let (asset_id, pack_id, width, height) = row?;
                    consider(&asset_id, width, height);
                    thumb_ids.entry(asset_id).or_default().push(format!("pack:{pack_id}"));
                }

                let (condition, mut params) = in_condition("asset_id", &chunk);
                params.push(text(BlobKind::Original.as_str()));
                params.push(text(StorageBackend::Telegram.as_str()));
                let mut statement =
                    conn.prepare(&format!("SELECT asset_id FROM blob_refs WHERE {condition} AND kind = ? AND backend = ?"))?;
                let rows = statement.query_map(rusqlite::params_from_iter(params.iter()), |row| row.get::<_, Option<String>>(0))?;
                for row in rows {
                    if let Some(asset_id) = row? {
                        remote.insert(asset_id);
                    }
                }

                let (condition, mut params) = in_condition("asset_id", &chunk);
                params.push(text(JobType::RemoteUpload.as_str()));
                params.push(text(BlobKind::Original.as_str()));
                let mut statuses = ACTIVE.to_vec();
                statuses.push(JobStatus::Failed);
                let mut statement = conn.prepare(&format!(
                    "SELECT asset_id, status FROM jobs WHERE {condition} AND type = ? AND json_extract(payload, '$.kind') = ? \
                     AND status IN ({})",
                    status_list(&statuses)
                ))?;
                let rows = statement.query_map(rusqlite::params_from_iter(params.iter()), |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?;
                for row in rows {
                    let (asset_id, status) = row?;
                    if ACTIVE.iter().any(|active| active.as_str() == status) {
                        states.insert(asset_id, "uploading".into());
                    } else {
                        states.entry(asset_id).or_insert_with(|| "failed".into());
                    }
                }
            }
            Ok(())
        })?;
        let mut result = HashMap::new();
        for asset_id in asset_ids {
            let (_, width, height) = largest.get(asset_id).cloned().unwrap_or((0, None, None));
            let mut ids = thumb_ids.get(asset_id).cloned().unwrap_or_default();
            ids.sort();
            let remote_state = if remote.contains(asset_id) {
                "remote".to_string()
            } else {
                states
                    .get(asset_id)
                    .cloned()
                    .unwrap_or_else(|| "local_only".to_string())
            };
            let thumbnail_etag = if ids.is_empty() {
                None
            } else {
                Some(sha1_hex(ids.join("|").as_bytes())[..16].to_string())
            };
            result.insert(
                asset_id.clone(),
                PhotoItemDetails {
                    width,
                    height,
                    remote_state,
                    thumbnail_etag,
                },
            );
        }
        Ok(result)
    }

    /// Per asset, whether its original is on this device: three queries for the whole page.
    pub fn local_states(&self, asset_ids: &[String]) -> Result<HashMap<String, LocalOriginalState>, DbError> {
        if asset_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let mut originals: Vec<(String, String, String)> = Vec::new();
        let mut cached: HashMap<String, bool> = HashMap::new();
        let mut in_sources: HashSet<String> = HashSet::new();
        self.db.with_conn(|conn| {
            for chunk in chunks(asset_ids) {
                let (condition, mut params) = in_condition("asset_id", &chunk);
                params.push(text(BlobKind::Original.as_str()));
                let mut statement = conn.prepare(&format!(
                    "SELECT asset_id, id, backend FROM blob_refs WHERE {condition} AND kind = ?"
                ))?;
                let rows = statement.query_map(rusqlite::params_from_iter(params.iter()), |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                })?;
                for row in rows {
                    originals.push(row?);
                }

                let (condition, mut params) = in_condition("asset_id", &chunk);
                params.push(text(BackupFileState::Done.as_str()));
                let mut statement = conn.prepare(&format!(
                    "SELECT asset_id FROM backup_files WHERE {condition} AND state = ?"
                ))?;
                let rows = statement.query_map(rusqlite::params_from_iter(params.iter()), |row| {
                    row.get::<_, Option<String>>(0)
                })?;
                for row in rows {
                    if let Some(asset_id) = row? {
                        in_sources.insert(asset_id);
                    }
                }
            }
            let blob_ids: Vec<String> = originals.iter().map(|(_, blob_id, _)| blob_id.clone()).collect();
            for chunk in chunks(&blob_ids) {
                let (condition, params) = in_condition("blob_ref_id", &chunk);
                let mut statement = conn.prepare(&format!(
                    "SELECT blob_ref_id, pinned FROM cache_entries WHERE {condition}"
                ))?;
                let rows = statement.query_map(rusqlite::params_from_iter(params.iter()), |row| {
                    Ok((row.get::<_, String>(0)?, read_column::<bool>(row, 1)?))
                })?;
                for row in rows {
                    let (blob_id, pinned) = row?;
                    cached.insert(blob_id, pinned);
                }
            }
            Ok(())
        })?;
        let mut pinned: HashSet<String> = HashSet::new();
        let mut local: HashSet<String> = in_sources;
        for (asset_id, blob_id, backend) in &originals {
            if backend == StorageBackend::Local.as_str() || cached.contains_key(blob_id) {
                local.insert(asset_id.clone());
            }
            if cached.get(blob_id).copied().unwrap_or(false) {
                pinned.insert(asset_id.clone());
            }
        }
        Ok(asset_ids
            .iter()
            .map(|asset_id| {
                (
                    asset_id.clone(),
                    LocalOriginalState {
                        offline_pinned: pinned.contains(asset_id),
                        locally_available: local.contains(asset_id),
                    },
                )
            })
            .collect())
    }

    pub fn video_asset_ids(&self, asset_ids: &[String]) -> Result<HashSet<String>, DbError> {
        if asset_ids.is_empty() {
            return Ok(HashSet::new());
        }
        self.db.with_conn(|conn| {
            let mut found = HashSet::new();
            for chunk in chunks(asset_ids) {
                let (condition, params) = in_condition("id", &chunk);
                let mut statement =
                    conn.prepare(&format!("SELECT id FROM assets WHERE {condition} AND kind = 'video'"))?;
                let rows =
                    statement.query_map(rusqlite::params_from_iter(params.iter()), |row| row.get::<_, String>(0))?;
                for row in rows {
                    found.insert(row?);
                }
            }
            Ok(found)
        })
    }

    /// Bytes of thumbnails and previews stored on this device (they are kept, never evicted).
    pub fn thumbnail_bytes(&self) -> Result<i64, DbError> {
        self.db.with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT CAST(total(size_bytes) AS INTEGER) FROM blob_refs WHERE kind IN (?, ?, ?) AND backend = ?",
                    [
                        BlobKind::Thumbnail.as_str(),
                        BlobKind::ThumbnailPack.as_str(),
                        BlobKind::Preview.as_str(),
                        StorageBackend::Local.as_str(),
                    ],
                    |row| row.get::<_, Option<i64>>(0),
                )?
                .unwrap_or(0))
        })
    }

    /// The smallest stored thumbnail whose longer side is at least `size`, else the largest one.
    pub fn thumbnail_for_size(&self, asset_id: &str, size: i64) -> Result<Option<BlobRef>, DbError> {
        let candidates: Vec<(i64, DateTime<Utc>, BlobRef)> = self.db.with_conn(|conn| {
            let columns = BlobRefModel::COLUMNS.len();
            let sql = format!(
                "SELECT {}, thumbnails.width, thumbnails.height, thumbnails.created_at FROM blob_refs \
                 JOIN thumbnails ON thumbnails.blob_ref_id = blob_refs.id \
                 JOIN assets ON assets.id = thumbnails.asset_id \
                 WHERE thumbnails.asset_id = ? AND {BLOB_OF_ITS_SPACE}",
                BlobRefModel::select_columns("blob_refs")
            );
            let mut statement = conn.prepare(&sql)?;
            let rows = statement.query_map([asset_id], |row| {
                Ok((
                    BlobRefModel::from_row(row)?,
                    read_column::<Option<i64>>(row, columns)?,
                    read_column::<Option<i64>>(row, columns + 1)?,
                    read_column::<DateTime<Utc>>(row, columns + 2)?,
                ))
            })?;
            let rows = rows.collect::<rusqlite::Result<Vec<_>>>()?;
            let models: Vec<BlobRefModel> = rows.iter().map(|row| row.0.clone()).collect();
            let refs = blob_refs_by_id(conn, &models)?;
            Ok(rows
                .into_iter()
                .filter_map(|(model, width, height, created_at)| {
                    let blob = refs.get(&model.id)?.clone();
                    Some((width.unwrap_or(0).max(height.unwrap_or(0)), created_at, blob))
                })
                .collect())
        })?;
        let Some(newest) = candidates.iter().map(|(_, created, _)| *created).max() else {
            return Ok(None);
        };
        // Only the latest generation (thumbnails are regenerated together).
        let mut current: Vec<(i64, &BlobRef)> = candidates
            .iter()
            .filter(|(_, created, _)| (newest - *created).num_milliseconds() < 600_000)
            .map(|(side, _, blob)| (*side, blob))
            .collect();
        if current.is_empty() {
            current = candidates.iter().map(|(side, _, blob)| (*side, blob)).collect();
        }
        let mut fitting: Vec<&(i64, &BlobRef)> = current.iter().filter(|item| item.0 >= size).collect();
        fitting.sort_by_key(|item| item.0);
        if let Some(first) = fitting.first() {
            return Ok(Some(first.1.clone()));
        }
        // The first of equal maxima wins.
        let mut best: Option<&(i64, &BlobRef)> = None;
        for item in &current {
            if best.is_none_or(|best| item.0 > best.0) {
                best = Some(item);
            }
        }
        Ok(best.map(|item| item.1.clone()))
    }

    /// Where the asset came from, oldest first, with device names in the same query.
    pub fn sources(&self, asset_id: &str) -> Result<Vec<SourceDetail>, DbError> {
        self.db.with_conn(|conn| {
            let mut statement = conn.prepare(
                "SELECT asset_sources.device_id, devices.name, asset_sources.kind, asset_sources.label, asset_sources.added_at \
                 FROM asset_sources LEFT OUTER JOIN devices ON devices.id = asset_sources.device_id \
                 WHERE asset_sources.asset_id = ? \
                 ORDER BY asset_sources.added_at, asset_sources.device_id, asset_sources.kind, asset_sources.label",
            )?;
            let rows = statement.query_map([asset_id], |row| {
                let label: String = row.get(3)?;
                Ok(SourceDetail {
                    device_id: row.get(0)?,
                    device_name: row.get(1)?,
                    kind: row.get(2)?,
                    label: if label.is_empty() { None } else { Some(label) },
                    added_at: read_column::<DateTime<Utc>>(row, 4)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    /// D4: the trashed asset this one replaced (`replaced_by`), while it is still in the trash.
    pub fn previous_version_id(&self, asset_id: &str) -> Result<Option<String>, DbError> {
        self.db.with_conn(|conn| {
            let mut statement = conn.prepare(
                "SELECT id FROM assets WHERE replaced_by = ? AND deleted_at IS NOT NULL ORDER BY deleted_at DESC, id DESC LIMIT 1",
            )?;
            let mut rows = statement.query([asset_id])?;
            Ok(match rows.next()? {
                Some(row) => Some(row.get(0)?),
                None => None,
            })
        })
    }

    /// This device's id once a vault exists (`devices.is_current`), else None.
    pub fn current_device_id(&self) -> Result<Option<String>, DbError> {
        self.db.with_conn(|conn| {
            let mut statement =
                conn.prepare("SELECT id FROM devices WHERE is_current = 1 AND removed_at IS NULL LIMIT 1")?;
            let mut rows = statement.query([])?;
            Ok(match rows.next()? {
                Some(row) => Some(row.get(0)?),
                None => None,
            })
        })
    }

    /// Devices that added at least one live asset (the search "Dispositivo" filter), by name.
    pub fn source_devices(&self, scope: &SpaceScope) -> Result<Vec<SourceDevice>, DbError> {
        let mut devices: Vec<SourceDevice> = self.db.with_conn(|conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT asset_sources.device_id, devices.name FROM asset_sources \
                 JOIN assets ON assets.id = asset_sources.asset_id \
                 LEFT OUTER JOIN devices ON devices.id = asset_sources.device_id \
                 WHERE assets.deleted_at IS NULL AND {} GROUP BY asset_sources.device_id, devices.name",
                in_scope("assets", "assets", scope)
            ))?;
            let rows = statement.query_map([], |row| {
                Ok(SourceDevice {
                    id: row.get(0)?,
                    name: row.get(1)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })?;
        devices.sort_by(|left, right| {
            (casefold(left.name.as_deref().unwrap_or("")), &left.id)
                .cmp(&(casefold(right.name.as_deref().unwrap_or("")), &right.id))
        });
        Ok(devices)
    }
}

/// Case folding for the names Bento shows (lowercase plus the `ß` → `ss` fold).
fn casefold(value: &str) -> String {
    value.to_lowercase().replace('ß', "ss")
}

/// SHA-1 hex digest (the thumbnail etag only; not used for security).
pub fn sha1_hex(data: &[u8]) -> String {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut message = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());
    for block in message.chunks(64) {
        let mut w = [0u32; 80];
        for (i, word) in block.chunks(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    h.iter().map(|word| format!("{word:08x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::test_support::{SHA, make_asset, migrated_database, now};
    use crate::repositories::assets::SQLiteAssetRepository;
    use bento_domain::assets::{AssetKind, AssetMode};
    use bento_ports::repositories::AssetRepositoryPort;

    #[test]
    fn sha1_matches_known_vectors() {
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(sha1_hex(b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
    }

    #[tokio::test]
    async fn details_report_dimensions_etags_and_local_state() {
        let (_dir, db) = migrated_database();
        let assets = SQLiteAssetRepository::new(db.clone());
        assets
            .add(&make_asset("asset_1", SHA, None, AssetKind::Image, AssetMode::Photos))
            .await
            .unwrap();
        db.with_conn(|conn| {
            let at = crate::db::models::format_datetime(&now());
            conn.execute(
                "INSERT INTO blob_refs (id, asset_id, backend, kind, object_key, size_bytes, created_at, encryption_mode, format_version, space_id) \
                 VALUES ('blob_t', 'asset_1', 'local', 'thumbnail', 'k', 10, ?1, 'none', 1, 'personal'), \
                        ('blob_o', 'asset_1', 'local', 'original', 'o', 99, ?1, 'none', 1, 'personal')",
                [&at],
            )?;
            conn.execute(
                "INSERT INTO thumbnails (id, asset_id, blob_ref_id, width, height, created_at) VALUES ('t1', 'asset_1', 'blob_t', 256, 192, ?1)",
                [&at],
            )?;
            Ok(())
        })
        .unwrap();
        let details = SQLitePhotoDetails::new(db.clone());
        let ids = vec!["asset_1".to_string(), "missing".to_string()];
        let found = details.details(&ids).unwrap();
        assert_eq!(found["asset_1"].width, Some(256));
        assert_eq!(found["asset_1"].remote_state, "local_only");
        assert_eq!(
            found["asset_1"].thumbnail_etag.as_deref(),
            Some(&sha1_hex(b"blob_t")[..16])
        );
        assert_eq!(found["missing"].thumbnail_etag, None);
        let local = details.local_states(&ids).unwrap();
        assert!(local["asset_1"].locally_available);
        assert!(!local["missing"].locally_available);
        assert_eq!(details.thumbnail_bytes().unwrap(), 10);
        assert_eq!(
            details.thumbnail_for_size("asset_1", 512).unwrap().unwrap().id,
            "blob_t"
        );
        assert_eq!(details.video_asset_ids(&ids).unwrap(), HashSet::new());
        assert_eq!(details.current_device_id().unwrap(), None);
    }
}

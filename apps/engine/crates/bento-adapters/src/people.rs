//! SQLite side of People and pets (`docs/design/people.md`, `docs/design/pets.md`) and the `bento-faces` and
//! `bento-pets` addons that analyze photos.
//!
//! `asset_faces`, `asset_pets` and `face_labels` hold the synced `asset_index` fields (written here after a local analysis or
//! correction, and by `sync::index_data` when a peer's arrive); `people` rows are the synced `person` entity, written
//! through captured sessions; `face_groups` is this device's grouping.

use std::collections::{BTreeSet, HashMap};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use parking_lot::Mutex;
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension};
use serde_json::Value as Json;

use bento_domain::assets::{AssetKind, AssetMode};
use bento_domain::errors::DomainError;
use bento_domain::people::{
    FACE_DIMS, FaceLabel, FacesRecord, Group, GroupingFace, PET_INDEX_BASE, PersonRef, PetsRecord, SubjectKind,
    face_key, normalize,
};
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_domain::storage::BlobKind;
use bento_ports::people::{
    AssetFace, CoverFace, FaceAnalyzerPort, GroupSummary, GroupingInput, PeopleCounts, PeopleStorePort, PersonRow,
    PetAnalyzerPort,
};

use crate::db::engine::{Database, DbError};
use crate::db::models::{PersonModel, format_datetime, parse_datetime, query_model};
use crate::media::{harden_command, runtime_error};
use crate::runtime::addon_manager::{resolve_faces_binary, resolve_pets_binary};
use crate::sync::index_data::{LabelsOf, read_labels, store_faces, store_labels, store_pets};

const LOGGER: &str = "bento.people";

/// A face's or pet's box and how good a cover it makes, kept from the last grouping input.
#[derive(Debug, Clone)]
struct FaceLook {
    bbox: [f32; 4],
    quality: f32,
    kind: SubjectKind,
    /// Of a pet: its cover is also the photo most like the rest of its group.
    vector: Option<Vec<f32>>,
}

/// Larger pets than this part of the photo make no better cover (a close-up of a belly).
const PET_COVER_AREA: f32 = 0.3;

/// How good a cover each face of `group` makes, in its order.
fn cover_qualities(group: &Group, looks: &HashMap<String, FaceLook>) -> Vec<f32> {
    let members: Vec<Option<&FaceLook>> = group
        .faces
        .iter()
        .map(|(asset_id, idx)| looks.get(&face_key(asset_id, *idx)))
        .collect();
    let mut sum: Vec<f32> = Vec::new();
    for vector in members.iter().flatten().filter_map(|look| look.vector.as_ref()) {
        sum.resize(vector.len(), 0.0);
        for (total, value) in sum.iter_mut().zip(vector) {
            *total += value;
        }
    }
    let center = normalize(&sum);
    members
        .iter()
        .map(|look| {
            look.map_or(0.0, |look| match &look.vector {
                Some(vector) => {
                    let likeness = vector.iter().zip(&center).map(|(a, b)| a * b).sum::<f32>().max(0.0);
                    look.quality * likeness * likeness
                }
                None => look.quality,
            })
        })
        .collect()
}

#[derive(Clone)]
pub struct SQLitePeopleStore {
    db: Database,
    looks: Arc<Mutex<HashMap<String, FaceLook>>>,
}

/// Live photo-mode images of the personal space (`assets` aliased `a`).
const LIVE_PHOTOS: &str = "a.deleted_at IS NULL AND a.space_id = ? AND a.mode = ? AND a.kind = ?";

fn live_params() -> Vec<Value> {
    vec![
        Value::Text(PERSONAL_SPACE_ID.to_string()),
        Value::Text(AssetMode::Photos.as_str().to_string()),
        Value::Text(AssetKind::Image.as_str().to_string()),
    ]
}

fn parse_box(text: Option<String>) -> Option<[f32; 4]> {
    let values: Vec<f32> = serde_json::from_str(&text?).ok()?;
    values.try_into().ok()
}

/// What most of a group is; an animal that is half cat, half dog is a dog.
fn most_of(people: i64, cats: i64, dogs: i64) -> SubjectKind {
    if people >= cats + dogs {
        SubjectKind::Person
    } else if cats > dogs {
        SubjectKind::Cat
    } else {
        SubjectKind::Dog
    }
}

fn person_row(model: PersonModel) -> PersonRow {
    PersonRow {
        id: model.id,
        name: model.name,
        hidden: model.hidden,
        merged_into: model.merged_into,
        created_at: model.created_at,
        deleted_at: model.deleted_at,
    }
}

fn read_person(conn: &Connection, person_id: &str) -> Result<Option<PersonRow>, DbError> {
    let sql = format!(
        "{} WHERE people.id = ?",
        <PersonModel as crate::db::models::Model>::select_sql()
    );
    Ok(query_model::<PersonModel>(conn, &sql, &[Value::Text(person_id.to_string())])?.map(person_row))
}

impl SQLitePeopleStore {
    pub fn new(db: Database) -> Self {
        Self {
            db,
            looks: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn read_input(conn: &Connection) -> Result<Option<(GroupingInput, HashMap<String, FaceLook>)>, DbError> {
        let (revision, grouped): (i64, i64) = conn.query_row(
            "SELECT revision, grouped_revision FROM people_meta WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if revision == grouped {
            return Ok(None);
        }
        let mut input = GroupingInput {
            revision,
            ..GroupingInput::default()
        };
        let mut looks = HashMap::new();
        read_grouping_faces(conn, &mut input, &mut looks)?;
        read_grouping_pets(conn, &mut input, &mut looks)?;
        read_grouping_people(conn, &mut input)?;
        Ok(Some((input, looks)))
    }
}

fn read_grouping_faces(
    conn: &Connection,
    input: &mut GroupingInput,
    looks: &mut HashMap<String, FaceLook>,
) -> Result<(), DbError> {
    let mut statement = conn.prepare(&format!(
        "SELECT f.asset_id, f.record, a.taken_local FROM asset_faces f JOIN assets a ON a.id = f.asset_id \
         WHERE {LIVE_PHOTOS} AND f.face_count > 0"
    ))?;
    let mut rows = statement.query(rusqlite::params_from_iter(live_params()))?;
    while let Some(row) = rows.next()? {
        let asset_id: String = row.get(0)?;
        let record: String = row.get(1)?;
        let sort_key: Option<String> = row.get(2)?;
        let Some(record) = serde_json::from_str::<Json>(&record)
            .ok()
            .and_then(|value| FacesRecord::from_field(&value).ok())
        else {
            continue;
        };
        for (idx, face) in record.items.into_iter().enumerate() {
            if face.small || face.vector.len() != FACE_DIMS {
                continue;
            }
            let idx = idx as u32;
            looks.insert(
                face_key(&asset_id, idx),
                FaceLook {
                    bbox: face.bbox,
                    quality: face.bbox[2] * face.bbox[3] * face.score,
                    kind: SubjectKind::Person,
                    vector: None,
                },
            );
            input.faces.push(GroupingFace {
                asset_id: asset_id.clone(),
                idx,
                sort_key: sort_key.clone().unwrap_or_default(),
                vector: face.vector,
            });
        }
    }
    Ok(())
}

fn read_grouping_pets(
    conn: &Connection,
    input: &mut GroupingInput,
    looks: &mut HashMap<String, FaceLook>,
) -> Result<(), DbError> {
    let mut statement = conn.prepare(&format!(
        "SELECT p.asset_id, p.record, a.taken_local FROM asset_pets p JOIN assets a ON a.id = p.asset_id \
         WHERE {LIVE_PHOTOS} AND p.pet_count > 0"
    ))?;
    let mut rows = statement.query(rusqlite::params_from_iter(live_params()))?;
    while let Some(row) = rows.next()? {
        let asset_id: String = row.get(0)?;
        let record: String = row.get(1)?;
        let sort_key: Option<String> = row.get(2)?;
        let Some(record) = serde_json::from_str::<Json>(&record)
            .ok()
            .and_then(|value| PetsRecord::from_field(&value).ok())
        else {
            continue;
        };
        for (idx, pet) in record.items.into_iter().enumerate() {
            let idx = PET_INDEX_BASE + idx as u32;
            looks.insert(
                face_key(&asset_id, idx),
                FaceLook {
                    bbox: pet.bbox,
                    quality: (pet.bbox[2] * pet.bbox[3]).clamp(0.0, PET_COVER_AREA).sqrt() * pet.score,
                    kind: pet.kind.into(),
                    vector: Some(pet.vector.clone()),
                },
            );
            input.faces.push(GroupingFace {
                asset_id: asset_id.clone(),
                idx,
                sort_key: sort_key.clone().unwrap_or_default(),
                vector: pet.vector,
            });
        }
    }
    Ok(())
}

/// The people, corrections and current groups of `input`.
fn read_grouping_people(conn: &Connection, input: &mut GroupingInput) -> Result<(), DbError> {
    {
        let mut statement = conn.prepare("SELECT id, merged_into, deleted_at FROM people")?;
        let rows = statement.query_map([], |row| {
            Ok(PersonRef {
                id: row.get(0)?,
                merged_into: row.get(1)?,
                deleted: row.get::<_, Option<String>>(2)?.is_some(),
            })
        })?;
        input.people = rows.collect::<Result<_, _>>()?;
    }
    {
        let mut statement = conn.prepare("SELECT asset_id, idx, person_id, verdict FROM face_labels")?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        for row in rows {
            let (asset_id, idx, person_id, verdict) = row?;
            if let (Ok(idx), Ok(verdict)) = (u32::try_from(idx), verdict.parse()) {
                input.labels.push(FaceLabel {
                    asset_id,
                    idx,
                    person_id,
                    verdict,
                });
            }
        }
    }
    let mut statement = conn.prepare("SELECT asset_id, idx, group_id FROM face_groups")?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    for row in rows {
        let (asset_id, idx, group_id) = row?;
        if let Ok(idx) = u32::try_from(idx) {
            input.assigned.insert(face_key(&asset_id, idx), group_id);
        }
    }
    Ok(())
}

/// Live photos with a preview and no row in `table`, newest first.
fn pending_in(conn: &Connection, table: &str, limit: i64) -> Result<Vec<String>, DbError> {
    let mut params = live_params();
    params.push(Value::Text(BlobKind::Preview.as_str().to_string()));
    params.push(Value::Integer(limit.max(0)));
    let mut statement = conn.prepare(&format!(
        "SELECT a.id FROM assets a WHERE {LIVE_PHOTOS} \
         AND NOT EXISTS (SELECT 1 FROM {table} f WHERE f.asset_id = a.id) \
         AND EXISTS (SELECT 1 FROM blob_refs b WHERE b.asset_id = a.id AND b.kind = ?) \
         ORDER BY a.taken_local DESC, a.id LIMIT ?"
    ))?;
    let rows = statement.query_map(rusqlite::params_from_iter(params), |row| row.get(0))?;
    Ok(rows.collect::<Result<Vec<String>, _>>()?)
}

#[async_trait]
impl PeopleStorePort for SQLitePeopleStore {
    async fn enabled(&self) -> Result<bool, DomainError> {
        Ok(self
            .db
            .with_conn_async(|conn| {
                Ok(conn.query_row("SELECT enabled FROM people_meta WHERE id = 1", [], |row| row.get(0))?)
            })
            .await?)
    }

    async fn set_enabled(&self, enabled: bool) -> Result<(), DomainError> {
        Ok(self
            .db
            .with_conn_async(move |conn| {
                conn.execute("UPDATE people_meta SET enabled = ? WHERE id = 1", [enabled])?;
                Ok(())
            })
            .await?)
    }

    async fn pending_assets(&self, limit: i64) -> Result<Vec<String>, DomainError> {
        Ok(self
            .db
            .with_conn_async(move |conn| pending_in(conn, "asset_faces", limit))
            .await?)
    }

    async fn pending_pet_assets(&self, limit: i64) -> Result<Vec<String>, DomainError> {
        Ok(self
            .db
            .with_conn_async(move |conn| pending_in(conn, "asset_pets", limit))
            .await?)
    }

    async fn counts(&self) -> Result<PeopleCounts, DomainError> {
        Ok(self
            .db
            .with_conn_async(|conn| {
                let row = conn.query_row(
                    &format!(
                        "SELECT count(*), count(f.asset_id), coalesce(sum(f.face_count), 0), count(p.asset_id), \
                         coalesce(sum(p.pet_count), 0) FROM assets a LEFT JOIN asset_faces f ON f.asset_id = a.id \
                         LEFT JOIN asset_pets p ON p.asset_id = a.id WHERE {LIVE_PHOTOS}"
                    ),
                    rusqlite::params_from_iter(live_params()),
                    |row| {
                        Ok(PeopleCounts {
                            photos: row.get(0)?,
                            analyzed: row.get(1)?,
                            faces: row.get(2)?,
                            pets_analyzed: row.get(3)?,
                            pets: row.get(4)?,
                        })
                    },
                )?;
                Ok(row)
            })
            .await?)
    }

    async fn save_faces(&self, asset_id: &str, record: &FacesRecord) -> Result<(), DomainError> {
        let (asset_id, record) = (asset_id.to_string(), record.clone());
        Ok(self
            .db
            .with_conn_async(move |conn| store_faces(conn, &asset_id, &record).map_err(DbError::Domain))
            .await?)
    }

    async fn save_pets(&self, asset_id: &str, record: &PetsRecord) -> Result<(), DomainError> {
        let (asset_id, record) = (asset_id.to_string(), record.clone());
        Ok(self
            .db
            .with_conn_async(move |conn| store_pets(conn, &asset_id, &record).map_err(DbError::Domain))
            .await?)
    }

    async fn pets_input(&self) -> Result<GroupingInput, DomainError> {
        Ok(self
            .db
            .with_conn_async(|conn| {
                let mut input = GroupingInput::default();
                read_grouping_pets(conn, &mut input, &mut HashMap::new())?;
                read_grouping_people(conn, &mut input)?;
                Ok(input)
            })
            .await?)
    }

    async fn grouping_input(&self) -> Result<Option<GroupingInput>, DomainError> {
        let found = self.db.with_conn_async(Self::read_input).await?;
        Ok(found.map(|(input, looks)| {
            *self.looks.lock() = looks;
            input
        }))
    }

    async fn save_groups(&self, groups: &[Group], revision: i64) -> Result<(), DomainError> {
        struct Row {
            asset_id: String,
            idx: u32,
            group_id: String,
            quality: f32,
            bbox: Option<String>,
            kind: SubjectKind,
        }
        let rows: Vec<Row> = {
            let guard = self.looks.lock();
            let looks = &*guard;
            groups
                .iter()
                .flat_map(|group| {
                    let qualities = cover_qualities(group, looks);
                    group
                        .faces
                        .iter()
                        .zip(qualities)
                        .map(move |((asset_id, idx), quality)| {
                            let look = looks.get(&face_key(asset_id, *idx));
                            Row {
                                asset_id: asset_id.clone(),
                                idx: *idx,
                                group_id: group.id.clone(),
                                quality,
                                bbox: look
                                    .map(|look| serde_json::to_string(&look.bbox.map(f64::from)).unwrap_or_default()),
                                kind: look.map_or(SubjectKind::Person, |look| look.kind),
                            }
                        })
                })
                .collect()
        };
        Ok(self
            .db
            .transaction_async(move |session| {
                let conn = session.conn();
                conn.execute("DELETE FROM face_groups", [])?;
                let mut statement = conn.prepare(
                    "INSERT OR REPLACE INTO face_groups (asset_id, idx, group_id, quality, box, kind) \
                     VALUES (?, ?, ?, ?, ?, ?)",
                )?;
                for row in rows {
                    statement.execute(rusqlite::params![
                        row.asset_id,
                        row.idx,
                        row.group_id,
                        f64::from(row.quality),
                        row.bbox,
                        row.kind.as_str()
                    ])?;
                }
                conn.execute("UPDATE people_meta SET grouped_revision = ? WHERE id = 1", [revision])?;
                Ok(())
            })
            .await?)
    }

    async fn groups(&self) -> Result<Vec<GroupSummary>, DomainError> {
        Ok(self
            .db
            .with_conn_async(|conn| {
                let mut statement = conn.prepare(
                    "WITH live AS (SELECT g.* , a.taken_local FROM face_groups g JOIN assets a ON a.id = g.asset_id \
                       WHERE a.deleted_at IS NULL), \
                     covers AS (SELECT group_id, asset_id, idx, box, row_number() OVER \
                       (PARTITION BY group_id ORDER BY quality DESC, asset_id, idx) AS rank FROM live) \
                     SELECT l.group_id, count(*), count(DISTINCT l.asset_id), max(l.taken_local), \
                       p.id, p.name, coalesce(p.hidden, 0), c.asset_id, c.idx, c.box, \
                       count(DISTINCT substr(l.taken_local, 1, 10)), \
                       sum(l.kind = 'person'), sum(l.kind = 'cat'), sum(l.kind = 'dog') \
                     FROM live l LEFT JOIN people p ON p.id = l.group_id AND p.deleted_at IS NULL \
                     LEFT JOIN covers c ON c.group_id = l.group_id AND c.rank = 1 \
                     GROUP BY l.group_id",
                )?;
                let rows = statement.query_map([], |row| {
                    let cover_asset: Option<String> = row.get(7)?;
                    let cover_idx: Option<i64> = row.get(8)?;
                    let cover_box = parse_box(row.get(9)?);
                    Ok(GroupSummary {
                        id: row.get(0)?,
                        face_count: row.get(1)?,
                        photo_count: row.get(2)?,
                        day_count: row.get(10)?,
                        kind: most_of(row.get(11)?, row.get(12)?, row.get(13)?),
                        newest: row.get(3)?,
                        person_id: row.get(4)?,
                        name: row.get(5)?,
                        hidden: row.get(6)?,
                        cover: match (cover_asset, cover_idx, cover_box) {
                            (Some(asset_id), Some(idx), Some(bbox)) => Some(CoverFace {
                                asset_id,
                                idx: idx as u32,
                                bbox,
                            }),
                            _ => None,
                        },
                    })
                })?;
                Ok(rows.collect::<Result<Vec<_>, _>>()?)
            })
            .await?)
    }

    async fn group_faces(&self, group_id: &str) -> Result<Vec<(String, u32)>, DomainError> {
        let group_id = group_id.to_string();
        Ok(self
            .db
            .with_conn_async(move |conn| {
                let mut statement =
                    conn.prepare("SELECT asset_id, idx FROM face_groups WHERE group_id = ? ORDER BY asset_id, idx")?;
                let rows = statement.query_map([group_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
                Ok(rows.collect::<Result<Vec<_>, _>>()?)
            })
            .await?)
    }

    async fn group_samples(&self, group_id: &str, limit: i64) -> Result<Vec<CoverFace>, DomainError> {
        let group_id = group_id.to_string();
        Ok(self
            .db
            .with_conn_async(move |conn| {
                let mut statement = conn.prepare(
                    // The best of each day first: four shots of one burst say no more than one.
                    "WITH days AS (SELECT g.asset_id, g.idx, g.box, g.quality, row_number() OVER \
                       (PARTITION BY substr(a.taken_local, 1, 10) ORDER BY g.quality DESC, g.asset_id, g.idx) AS rank \
                       FROM face_groups g JOIN assets a ON a.id = g.asset_id \
                       WHERE g.group_id = ? AND a.deleted_at IS NULL AND g.box IS NOT NULL) \
                     SELECT asset_id, idx, box FROM days ORDER BY rank, quality DESC, asset_id, idx LIMIT ?",
                )?;
                let rows = statement.query_map(rusqlite::params![group_id, limit.max(0)], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, u32>(1)?, parse_box(row.get(2)?)))
                })?;
                let mut samples = Vec::new();
                for row in rows {
                    let (asset_id, idx, bbox) = row?;
                    if let Some(bbox) = bbox {
                        samples.push(CoverFace { asset_id, idx, bbox });
                    }
                }
                Ok(samples)
            })
            .await?)
    }

    async fn group_photos(&self, group_id: &str, offset: i64, limit: i64) -> Result<Vec<String>, DomainError> {
        let group_id = group_id.to_string();
        Ok(self
            .db
            .with_conn_async(move |conn| {
                let mut statement = conn.prepare(
                    "SELECT DISTINCT a.id, a.taken_local FROM face_groups g JOIN assets a ON a.id = g.asset_id \
                     WHERE g.group_id = ? AND a.deleted_at IS NULL ORDER BY a.taken_local DESC, a.id LIMIT ? OFFSET ?",
                )?;
                let rows = statement.query_map(rusqlite::params![group_id, limit.max(0), offset.max(0)], |row| {
                    row.get(0)
                })?;
                Ok(rows.collect::<Result<Vec<String>, _>>()?)
            })
            .await?)
    }

    async fn asset_faces(&self, asset_id: &str) -> Result<Vec<AssetFace>, DomainError> {
        let asset_id = asset_id.to_string();
        Ok(self
            .db
            .with_conn_async(move |conn| {
                let record: Option<String> = conn
                    .query_row(
                        "SELECT record FROM asset_faces WHERE asset_id = ?",
                        [&asset_id],
                        |row| row.get(0),
                    )
                    .optional()?;
                let pets: Option<String> = conn
                    .query_row("SELECT record FROM asset_pets WHERE asset_id = ?", [&asset_id], |row| {
                        row.get(0)
                    })
                    .optional()?;
                let faces = record
                    .and_then(|text| serde_json::from_str::<Json>(&text).ok())
                    .and_then(|value| FacesRecord::from_field(&value).ok())
                    .map_or_else(Vec::new, |record| record.items);
                let pets = pets
                    .and_then(|text| serde_json::from_str::<Json>(&text).ok())
                    .and_then(|value| PetsRecord::from_field(&value).ok())
                    .map_or_else(Vec::new, |record| record.items);
                // Faces, then pets, each with the index the rest of People knows it by.
                let found = faces
                    .iter()
                    .enumerate()
                    .map(|(n, face)| (n as u32, face.bbox, face.small, SubjectKind::Person))
                    .chain(
                        pets.iter()
                            .enumerate()
                            .map(|(n, pet)| (PET_INDEX_BASE + n as u32, pet.bbox, false, pet.kind.into())),
                    );
                let mut groups: HashMap<u32, (String, Option<String>, Option<String>)> = HashMap::new();
                let mut statement = conn.prepare(
                    "SELECT g.idx, g.group_id, p.id, p.name FROM face_groups g \
                     LEFT JOIN people p ON p.id = g.group_id AND p.deleted_at IS NULL WHERE g.asset_id = ?",
                )?;
                let rows = statement.query_map([&asset_id], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get(2)?,
                        row.get(3)?,
                    ))
                })?;
                for row in rows {
                    let (idx, group, person, name) = row?;
                    groups.insert(idx as u32, (group, person, name));
                }
                Ok(found
                    .map(|(idx, bbox, small, kind)| {
                        let (group_id, person_id, name) = match groups.remove(&idx) {
                            Some((group, person, name)) => (Some(group), person, name),
                            None => (None, None, None),
                        };
                        AssetFace {
                            idx,
                            bbox,
                            small,
                            kind,
                            group_id,
                            person_id,
                            name,
                        }
                    })
                    .collect())
            })
            .await?)
    }

    async fn person(&self, person_id: &str) -> Result<Option<PersonRow>, DomainError> {
        let person_id = person_id.to_string();
        Ok(self
            .db
            .with_conn_async(move |conn| read_person(conn, &person_id))
            .await?)
    }

    async fn save_person(&self, person: &PersonRow) -> Result<(), DomainError> {
        let person = person.clone();
        Ok(self
            .db
            .transaction_async(move |session| {
                let now = chrono::Utc::now();
                session.merge_model(&PersonModel {
                    id: person.id,
                    name: person.name,
                    hidden: person.hidden,
                    merged_into: person.merged_into,
                    created_at: person.created_at,
                    updated_at: now,
                    deleted_at: person.deleted_at,
                })
            })
            .await?)
    }

    async fn labels(&self, asset_id: &str) -> Result<Vec<FaceLabel>, DomainError> {
        let asset_id = asset_id.to_string();
        Ok(self
            .db
            .with_conn_async(move |conn| read_labels(conn, &asset_id).map_err(DbError::Domain))
            .await?)
    }

    async fn set_labels(&self, asset_id: &str, labels: &[FaceLabel]) -> Result<(), DomainError> {
        let (asset_id, labels) = (asset_id.to_string(), labels.to_vec());
        Ok(self
            .db
            .transaction_async(move |session| {
                let conn = session.conn();
                store_labels(conn, &asset_id, LabelsOf::Faces, &labels)
                    .and_then(|()| store_labels(conn, &asset_id, LabelsOf::Pets, &labels))
                    .map_err(DbError::Domain)
            })
            .await?)
    }

    async fn assign_faces(&self, faces: &[(String, u32)], group_id: &str) -> Result<(), DomainError> {
        let (faces, group_id) = (faces.to_vec(), group_id.to_string());
        Ok(self
            .db
            .transaction_async(move |session| {
                let conn = session.conn();
                let mut statement =
                    conn.prepare("UPDATE face_groups SET group_id = ? WHERE asset_id = ? AND idx = ?")?;
                for (asset_id, idx) in faces {
                    statement.execute(rusqlite::params![group_id, asset_id, idx])?;
                }
                Ok(())
            })
            .await?)
    }

    async fn delete_all(&self) -> Result<Vec<String>, DomainError> {
        let assets = self
            .db
            .transaction_async(|session| {
                let assets: BTreeSet<String> = {
                    let mut statement = session.conn().prepare(
                        "SELECT asset_id FROM asset_faces UNION SELECT asset_id FROM asset_pets \
                         UNION SELECT asset_id FROM face_labels",
                    )?;
                    let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
                    rows.collect::<Result<_, _>>()?
                };
                // Captured: every device purges the people.
                session.delete_where("people", "1 = 1", &[])?;
                let conn = session.conn();
                conn.execute_batch(
                    "DELETE FROM face_groups; DELETE FROM face_labels; DELETE FROM asset_faces; \
                     DELETE FROM asset_pets; \
                     UPDATE people_meta SET grouped_revision = revision;",
                )?;
                Ok(assets.into_iter().collect::<Vec<_>>())
            })
            .await?;
        self.looks.lock().clear();
        Ok(assets)
    }
}

/// Wall-clock limit of one `--batch` run of a helper, per photo.
const SECONDS_PER_PHOTO: u64 = 30;

/// The `bento-faces` addon, run once per batch (`--batch`: one path per stdin line, one JSON line back per path).
#[derive(Debug, Clone, Default)]
pub struct FaceAddonAnalyzer {
    data_dir: Option<PathBuf>,
    binary: Option<PathBuf>,
}

impl FaceAddonAnalyzer {
    pub fn new(data_dir: Option<PathBuf>, binary: Option<PathBuf>) -> Self {
        Self { data_dir, binary }
    }

    fn helper(&self) -> Option<PathBuf> {
        if let Some(binary) = self.binary.as_ref().filter(|binary| binary.is_file()) {
            return Some(binary.clone());
        }
        resolve_faces_binary(self.data_dir.as_deref(), None)
    }
}

/// The `bento-pets` addon, run like [`FaceAddonAnalyzer`].
#[derive(Debug, Clone, Default)]
pub struct PetAddonAnalyzer {
    data_dir: Option<PathBuf>,
    binary: Option<PathBuf>,
}

impl PetAddonAnalyzer {
    pub fn new(data_dir: Option<PathBuf>, binary: Option<PathBuf>) -> Self {
        Self { data_dir, binary }
    }

    fn helper(&self) -> Option<PathBuf> {
        if let Some(binary) = self.binary.as_ref().filter(|binary| binary.is_file()) {
            return Some(binary.clone());
        }
        resolve_pets_binary(self.data_dir.as_deref(), None)
    }
}

/// What one helper writes: the key of its record in each line, and how to read it.
struct Helper<T> {
    name: &'static str,
    key: &'static str,
    parse: fn(&Json) -> Result<T, DomainError>,
}

const FACES_HELPER: Helper<FacesRecord> = Helper {
    name: "bento-faces",
    key: "faces",
    parse: FacesRecord::from_field,
};

const PETS_HELPER: Helper<PetsRecord> = Helper {
    name: "bento-pets",
    key: "pets",
    parse: PetsRecord::from_field,
};

/// Parses one `--batch` output line: `Some` record, `None` for an unreadable image.
fn parse_batch_line<T>(helper: &Helper<T>, line: &str) -> Result<Option<T>, DomainError> {
    let name = helper.name;
    let value: Json =
        serde_json::from_str(line).map_err(|_| runtime_error(format!("{name} wrote a line that is not JSON")))?;
    if value.get("error").is_some() {
        return Ok(None);
    }
    let record = value
        .get(helper.key)
        .ok_or_else(|| runtime_error(format!("{name} wrote a line without {}", helper.key)))?;
    (helper.parse)(record).map(Some)
}

fn run_batch<T>(helper: &Helper<T>, binary: &Path, paths: &[PathBuf]) -> Result<Vec<Option<T>>, DomainError> {
    let name = helper.name;
    let mut command = Command::new(binary);
    // First: it also closes stdin, which the batch needs.
    harden_command(&mut command);
    command
        .arg("--batch")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| runtime_error(format!("{name} could not start: {error}")))?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    let input: String = paths.iter().map(|path| format!("{}\n", path.display())).collect();
    // Closing stdin (end of this thread) ends the helper's loop.
    std::thread::spawn(move || {
        let _ = stdin.write_all(input.as_bytes());
    });
    let stdout = child.stdout.take().expect("piped stdout");
    let (sender, receiver) = std::sync::mpsc::channel::<std::io::Result<String>>();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if sender.send(line).is_err() {
                return;
            }
        }
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(SECONDS_PER_PHOTO * paths.len().max(1) as u64);
    let mut results = Vec::with_capacity(paths.len());
    let outcome = loop {
        if results.len() == paths.len() {
            break Ok(());
        }
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match receiver.recv_timeout(left) {
            Ok(Ok(line)) if line.trim().is_empty() => {}
            Ok(Ok(line)) => match parse_batch_line(helper, &line) {
                Ok(record) => results.push(record),
                Err(error) => break Err(error),
            },
            Ok(Err(error)) => break Err(runtime_error(format!("{name} output: {error}"))),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                break Err(runtime_error(format!("{name} timed out")));
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                break Err(runtime_error(format!("{name} stopped early")));
            }
        }
    };
    if outcome.is_err() {
        let _ = child.kill();
    }
    let status = child.wait();
    if let Err(error) = outcome {
        let mut message = String::new();
        if let Some(mut stderr) = child.stderr.take() {
            let _ = std::io::Read::read_to_string(&mut stderr, &mut message);
        }
        let tail: String = message
            .trim()
            .chars()
            .rev()
            .take(500)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        tracing::warn!(target: LOGGER, "{name} failed ({status:?}): {}: {tail}", error.message);
        return Err(error);
    }
    Ok(results)
}

#[async_trait]
impl FaceAnalyzerPort for FaceAddonAnalyzer {
    fn is_available(&self) -> bool {
        self.helper().is_some()
    }

    async fn analyze(&self, paths: &[&Path]) -> Result<Vec<Option<FacesRecord>>, DomainError> {
        let Some(helper) = self.helper() else {
            return Err(runtime_error("The face addon is not installed".to_string()));
        };
        let paths: Vec<PathBuf> = paths.iter().map(|path| path.to_path_buf()).collect();
        tokio::task::spawn_blocking(move || run_batch(&FACES_HELPER, &helper, &paths))
            .await
            .map_err(|error| runtime_error(format!("bento-faces task: {error}")))?
    }
}

#[async_trait]
impl PetAnalyzerPort for PetAddonAnalyzer {
    fn is_available(&self) -> bool {
        self.helper().is_some()
    }

    async fn analyze(&self, paths: &[&Path]) -> Result<Vec<Option<PetsRecord>>, DomainError> {
        let Some(helper) = self.helper() else {
            return Err(runtime_error("The pets addon is not installed".to_string()));
        };
        let paths: Vec<PathBuf> = paths.iter().map(|path| path.to_path_buf()).collect();
        tokio::task::spawn_blocking(move || run_batch(&PETS_HELPER, &helper, &paths))
            .await
            .map_err(|error| runtime_error(format!("bento-pets task: {error}")))?
    }
}

#[cfg(test)]
#[path = "people_tests.rs"]
mod tests;

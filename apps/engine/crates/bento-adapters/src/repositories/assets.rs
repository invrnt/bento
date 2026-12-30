use std::collections::{BTreeSet, HashMap, HashSet};

use async_trait::async_trait;
use base64::Engine as _;
use chrono::{DateTime, NaiveDate, Utc};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension};
use serde_json::Value as JsonValue;

use bento_domain::assets::{Asset, AssetKind, AssetMode, MediaSubtype, ProcessingState};
use bento_domain::errors::DomainError;
use bento_domain::photo_layout::Placement;
use bento_domain::photo_time::CaptureSource;
use bento_domain::photos::{MemoryDay, TimelineFilter, TimelineFilterSpec, TimelineGroup, TimelineMonth};
use bento_domain::spaces::SpaceScope;
use bento_ports::repositories::{AssetRepositoryPort, EditReplacement};

use crate::db::engine::{Database, DbError};
use crate::db::models::{
    AssetModel, JsonDumpStyle, Model, dump_json, format_datetime, parse_datetime, query_model, query_models,
};
use crate::repositories::batching::{chunks, in_condition, parent_conditions};
use crate::repositories::ids::new_id;
use crate::repositories::mappers::{ASSET_UNMAPPED, asset_from_model, asset_to_model};
use crate::repositories::space_filter::{by_space, in_scope};

#[derive(Clone)]
pub struct SQLiteAssetRepository {
    db: Database,
}

fn select_assets(tail: &str) -> String {
    format!("{} {tail}", AssetModel::select_sql())
}

/// The columns an edited photo takes from the version it replaces (D4), as stored: a placement or date source this
/// version cannot read is copied as it is.
const EDIT_INHERITED: [&str; 7] = [
    "folder_id",
    "favorite",
    "placement",
    "taken_at",
    "taken_offset_min",
    "taken_local",
    "taken_source",
];

fn text(value: &str) -> Value {
    Value::Text(value.to_string())
}

fn to_assets(models: &[AssetModel]) -> Result<Vec<Asset>, DbError> {
    models.iter().map(asset_from_model).collect()
}

/// A newer device may have synced a kind, subtype, placement or date source this version reads as unknown: an edit made
/// here leaves it as it is, so it is there when this device updates.
fn keep_unread_values(conn: &Connection, model: &mut AssetModel) -> Result<(), DbError> {
    let stored = conn
        .query_row(
            "SELECT kind, media_subtype, placement, taken_source FROM assets WHERE id = ?",
            [&model.id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((kind, media_subtype, placement, taken_source)) = stored else {
        return Ok(());
    };
    if model.kind == AssetKind::Other.as_str() && kind.parse::<AssetKind>().is_err() {
        model.kind = kind;
    }
    if model.placement == Placement::Auto.as_str() && placement.parse::<Placement>().is_err() {
        model.placement = placement;
    }
    if model.media_subtype.is_none() {
        model.media_subtype = media_subtype.filter(|value| value.parse::<MediaSubtype>().is_err());
    }
    if model.taken_source.is_none() {
        model.taken_source = taken_source.filter(|value| value.parse::<CaptureSource>().is_err());
    }
    Ok(())
}

impl SQLiteAssetRepository {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub fn database(&self) -> &Database {
        &self.db
    }

    pub fn get_sync(&self, asset_id: &str) -> Result<Option<Asset>, DbError> {
        self.db.with_conn(|conn| {
            let sql = select_assets("WHERE assets.id = ? AND assets.deleted_at IS NULL");
            query_model::<AssetModel>(conn, &sql, &[text(asset_id)])?
                .as_ref()
                .map(asset_from_model)
                .transpose()
        })
    }

    pub fn get_by_sha256_sync(&self, sha256: &str) -> Result<Option<Asset>, DbError> {
        self.db.with_conn(|conn| {
            let sql = select_assets(
                "WHERE assets.sha256 = ? AND assets.deleted_at IS NULL ORDER BY assets.created_at DESC, assets.id DESC LIMIT 1",
            );
            query_model::<AssetModel>(conn, &sql, &[text(sha256)])?.as_ref().map(asset_from_model).transpose()
        })
    }

    pub fn get_many(&self, asset_ids: &[String]) -> Result<HashMap<String, Asset>, DbError> {
        self.db.with_conn(|conn| {
            let mut found = HashMap::new();
            for chunk in chunks(asset_ids) {
                let (condition, params) = in_condition("assets.id", &chunk);
                let sql = select_assets(&format!("WHERE {condition} AND assets.deleted_at IS NULL"));
                for model in query_models::<AssetModel>(conn, &sql, &params)? {
                    found.insert(model.id.clone(), asset_from_model(&model)?);
                }
            }
            Ok(found)
        })
    }

    pub fn get_many_by_sha256(
        &self,
        sha256s: &[String],
        scope: &SpaceScope,
    ) -> Result<HashMap<String, Asset>, DbError> {
        let space = in_scope("assets", "assets", scope);
        self.db.with_conn(|conn| {
            let mut found: HashMap<String, Asset> = HashMap::new();
            for chunk in chunks(sha256s) {
                let (condition, params) = in_condition("assets.sha256", &chunk);
                let sql = select_assets(&format!(
                    "WHERE {condition} AND assets.deleted_at IS NULL AND {space} \
                     ORDER BY assets.created_at DESC, assets.id DESC"
                ));
                for model in query_models::<AssetModel>(conn, &sql, &params)? {
                    if !found.contains_key(&model.sha256) {
                        found.insert(model.sha256.clone(), asset_from_model(&model)?);
                    }
                }
            }
            Ok(found)
        })
    }

    pub fn list_in_folders(
        &self,
        folder_ids: &[Option<String>],
        limit: Option<i64>,
        scope: &SpaceScope,
    ) -> Result<Vec<Asset>, DbError> {
        let space = in_scope("assets", "assets", scope);
        self.db.with_conn(|conn| {
            let mut found: Vec<Asset> = Vec::new();
            for (condition, mut params) in parent_conditions("assets.folder_id", folder_ids) {
                let remaining = limit.map(|limit| limit - found.len() as i64);
                if matches!(remaining, Some(remaining) if remaining <= 0) {
                    break;
                }
                let mut sql = select_assets(&format!(
                    "WHERE {condition} AND assets.deleted_at IS NULL AND {space} \
                     ORDER BY assets.folder_id, assets.filename, assets.id"
                ));
                if let Some(remaining) = remaining {
                    sql.push_str(" LIMIT ?");
                    params.push(Value::Integer(remaining));
                }
                found.extend(to_assets(&query_models::<AssetModel>(conn, &sql, &params)?)?);
            }
            Ok(found)
        })
    }

    pub fn add_sync(&self, asset: &Asset) -> Result<(), DbError> {
        self.db
            .transaction(|session| session.insert_model(&asset_to_model(asset)))
    }

    pub fn save_sync(&self, asset: &Asset) -> Result<(), DbError> {
        self.db.transaction(|session| {
            let mut model = asset_to_model(asset);
            keep_unread_values(session, &mut model)?;
            session.merge_model_without(&model, ASSET_UNMAPPED)
        })
    }

    pub fn advance_processing_state_sync(
        &self,
        asset_id: &str,
        state: ProcessingState,
        at: DateTime<Utc>,
    ) -> Result<bool, DbError> {
        self.db.transaction(|session| {
            let stored: Option<String> = session
                .query_row("SELECT processing_state FROM assets WHERE id = ?", [asset_id], |row| {
                    row.get(0)
                })
                .optional()?;
            let Some(stored) = stored else {
                return Ok(false);
            };
            let movable = stored
                .parse::<ProcessingState>()
                .is_ok_and(|stored| stored == state || stored.can_transition_to(state));
            if movable {
                session.update_where(
                    "assets",
                    &[
                        ("processing_state", text(state.as_str())),
                        ("updated_at", text(&format_datetime(&at))),
                    ],
                    "id = ?",
                    &[text(asset_id)],
                )?;
            }
            Ok(true)
        })
    }

    pub fn replace_with_edit_sync(
        &self,
        old_id: &str,
        new_id: &str,
        filename: &str,
        at: DateTime<Utc>,
    ) -> Result<Option<EditReplacement>, DbError> {
        self.db.transaction(|session| {
            let new_exists = session
                .query_row("SELECT 1 FROM assets WHERE id = ?", [new_id], |_| Ok(()))
                .optional()?
                .is_some();
            let sql = format!(
                "SELECT {}, deleted_at, replaced_by FROM assets WHERE id = ?",
                EDIT_INHERITED.join(", ")
            );
            let old = session
                .query_row(&sql, [old_id], |row| {
                    let inherited = (0..EDIT_INHERITED.len())
                        .map(|index| row.get::<_, Value>(index))
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    let deleted_at: Option<String> = row.get(EDIT_INHERITED.len())?;
                    let replaced_by: Option<String> = row.get(EDIT_INHERITED.len() + 1)?;
                    Ok((inherited, deleted_at.is_some(), replaced_by))
                })
                .optional()?;
            let (Some((inherited, old_trashed, replaced_by)), true) = (old, new_exists) else {
                return Ok(None);
            };
            let updated_at = text(&format_datetime(&at));
            let mut set: Vec<(&str, Value)> = EDIT_INHERITED.iter().copied().zip(inherited).collect();
            set.push(("filename", text(filename)));
            set.push(("updated_at", updated_at.clone()));
            session.update_where("assets", &set, "id = ?", &[text(new_id)])?;
            if !old_trashed {
                session.update_where(
                    "assets",
                    &[
                        ("deleted_at", updated_at.clone()),
                        ("replaced_by", text(new_id)),
                        ("updated_at", updated_at),
                    ],
                    "id = ?",
                    &[text(old_id)],
                )?;
            } else if replaced_by.as_deref() != Some(new_id) {
                session.update_where(
                    "assets",
                    &[("replaced_by", text(new_id)), ("updated_at", updated_at)],
                    "id = ?",
                    &[text(old_id)],
                )?;
            }
            let sql = select_assets("WHERE assets.id = ?");
            let Some(model) = query_model::<AssetModel>(session, &sql, &[text(new_id)])? else {
                return Ok(None);
            };
            Ok(Some(EditReplacement {
                asset: asset_from_model(&model)?,
                trashed_old: !old_trashed,
            }))
        })
    }

    pub fn set_thumbhash_sync(&self, asset_id: &str, thumbhash: &str, at: DateTime<Utc>) -> Result<bool, DbError> {
        self.db.transaction(|session| {
            let updated = session.update_where(
                "assets",
                &[
                    ("thumbhash", text(thumbhash)),
                    ("updated_at", text(&format_datetime(&at))),
                ],
                "id = ?",
                &[text(asset_id)],
            )?;
            Ok(updated > 0)
        })
    }

    /// Non-trashed assets in id order, after `after_id` (keyset pages for whole-library jobs).
    pub fn list_live(&self, after_id: Option<&str>, limit: i64) -> Result<Vec<Asset>, DbError> {
        self.db.with_conn(|conn| {
            let mut params = Vec::new();
            let mut condition = "assets.deleted_at IS NULL".to_string();
            if let Some(after_id) = after_id {
                condition.push_str(" AND assets.id > ?");
                params.push(text(after_id));
            }
            params.push(Value::Integer(limit.max(1)));
            let sql = select_assets(&format!("WHERE {condition} ORDER BY assets.id ASC LIMIT ?"));
            to_assets(&query_models::<AssetModel>(conn, &sql, &params)?)
        })
    }

    /// Live assets of one mode, most recently updated first (ties by id).
    pub fn list_recent_sync(
        &self,
        mode: AssetMode,
        limit: i64,
        favorite_only: bool,
        scope: &SpaceScope,
    ) -> Result<Vec<Asset>, DbError> {
        let sql = recent_sql(favorite_only, scope);
        self.db.with_conn(|conn| {
            to_assets(&query_models::<AssetModel>(
                conn,
                &sql,
                &[text(mode.as_str()), Value::Integer(limit.max(1))],
            )?)
        })
    }

    /// Of `space_id` only. Includes trashed assets; a live one wins over a trashed one.
    pub fn get_by_sha256_any_sync(&self, sha256: &str, space_id: &str) -> Result<Option<Asset>, DbError> {
        self.db.with_conn(|conn| {
            let sql = select_assets(
                "WHERE assets.sha256 = ? AND assets.space_id = ? ORDER BY (assets.deleted_at IS NOT NULL), \
                 assets.created_at DESC, assets.id DESC LIMIT 1",
            );
            query_model::<AssetModel>(conn, &sql, &[text(sha256), text(space_id)])?
                .as_ref()
                .map(asset_from_model)
                .transpose()
        })
    }

    /// The spaces of the live assets among `asset_ids`.
    pub fn spaces_of_sync(&self, asset_ids: &[String]) -> Result<BTreeSet<String>, DbError> {
        self.db.with_conn(|conn| {
            let mut spaces = BTreeSet::new();
            for chunk in chunks(asset_ids) {
                let (condition, params) = in_condition("id", &chunk);
                let mut statement = conn.prepare(&format!(
                    "SELECT DISTINCT space_id FROM assets WHERE {condition} AND deleted_at IS NULL"
                ))?;
                let rows =
                    statement.query_map(rusqlite::params_from_iter(params.iter()), |row| row.get::<_, String>(0))?;
                for row in rows {
                    spaces.insert(row?);
                }
            }
            Ok(spaces)
        })
    }

    /// File names of the live assets directly in `folder_id` (`None` = the root of `space_id`).
    pub fn names_in_folder_sync(&self, folder_id: Option<&str>, space_id: &str) -> Result<HashSet<String>, DbError> {
        let space = in_scope("assets", "assets", &SpaceScope::one(space_id));
        self.db.with_conn(|conn| {
            let (condition, params) = match folder_id {
                None => ("folder_id IS NULL", vec![]),
                Some(folder_id) => ("folder_id = ?", vec![text(folder_id)]),
            };
            let mut statement = conn.prepare(&format!(
                "SELECT filename FROM assets WHERE {condition} AND deleted_at IS NULL AND {space}"
            ))?;
            let rows = statement.query_map(rusqlite::params_from_iter(params.iter()), |row| row.get::<_, String>(0))?;
            Ok(rows.collect::<rusqlite::Result<HashSet<String>>>()?)
        })
    }

    /// Newest first by local capture time (`taken_local DESC, id DESC`); cursors are keyset positions (`k.`).
    pub fn list_photos_timeline_sync(
        &self,
        filter: &TimelineFilterSpec,
        cursor: Option<&str>,
        limit: i64,
    ) -> Result<(Vec<TimelineGroup>, Option<String>), DbError> {
        let keyset = decode_timeline_cursor(cursor)?;
        let limit = limit.max(1);
        let (sql, params) = timeline_sql(filter, keyset.as_ref(), limit + 1);
        let rows: Vec<(String, Option<String>, String)> = self.db.with_conn(|conn| {
            let mut statement = conn.prepare(&sql)?;
            let rows = statement.query_map(rusqlite::params_from_iter(params.iter()), |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })?;

        let visible = &rows[..rows.len().min(limit as usize)];
        let mut groups: Vec<(NaiveDate, Vec<String>)> = Vec::new();
        let mut positions: HashMap<NaiveDate, usize> = HashMap::new();
        for (asset_id, taken_local, created_at) in visible {
            // A capture time that is no date counts as none: one row never takes the whole timeline down.
            let day = match taken_local.as_deref().and_then(day_of) {
                Some(day) => day,
                None => parse_datetime(created_at)
                    .ok_or_else(|| DbError::invalid(format!("invalid created_at {created_at:?}")))?
                    .date_naive(),
            };
            match positions.get(&day) {
                Some(index) => groups[*index].1.push(asset_id.clone()),
                None => {
                    positions.insert(day, groups.len());
                    groups.push((day, vec![asset_id.clone()]));
                }
            }
        }
        let next_cursor = match visible.last() {
            Some((last_id, last_local, _)) if rows.len() as i64 > limit => {
                Some(encode_timeline_cursor(last_local.as_deref(), last_id))
            }
            _ => None,
        };
        Ok((
            groups
                .into_iter()
                .map(|(day, asset_ids)| TimelineGroup { day, asset_ids })
                .collect(),
            next_cursor,
        ))
    }

    /// Local months newest first with counts and the cursor of each month's first item: one grouped query.
    pub fn photos_month_index_sync(&self, filter: &TimelineFilterSpec) -> Result<Vec<TimelineMonth>, DbError> {
        let (sql, params) = month_index_sql(filter);
        self.db.with_conn(|conn| {
            let mut statement = conn.prepare(&sql)?;
            let rows = statement.query_map(rusqlite::params_from_iter(params.iter()), |row| {
                Ok((row.get::<_, Option<String>>(0)?, row.get::<_, i64>(1)?))
            })?;
            let mut months = Vec::new();
            for row in rows {
                let (month, count) = row?;
                if let Some(month) = month.filter(|month| !month.is_empty()) {
                    months.push(TimelineMonth {
                        first_cursor: prefix_cursor(&month),
                        month,
                        count,
                    });
                }
            }
            Ok(months)
        })
    }

    /// Ids with `taken_local` in `[local_from, local_to)` (either bound open when None), newest first.
    pub fn photo_ids_in_range_sync(
        &self,
        filter: &TimelineFilterSpec,
        local_from: Option<&str>,
        local_to: Option<&str>,
        limit: i64,
    ) -> Result<Vec<String>, DbError> {
        let (from, mut conditions, mut params) = filter_sql(filter);
        if let Some(local_from) = local_from {
            conditions.push("assets.taken_local >= ?".into());
            params.push(text(local_from));
        }
        if let Some(local_to) = local_to {
            conditions.push("assets.taken_local < ?".into());
            params.push(text(local_to));
        }
        params.push(Value::Integer(limit.max(0)));
        let sql = format!(
            "SELECT assets.id FROM {from} WHERE {} ORDER BY assets.taken_local DESC, assets.id DESC LIMIT ?",
            conditions.join(" AND ")
        );
        self.db.with_conn(|conn| {
            let mut statement = conn.prepare(&sql)?;
            let rows = statement.query_map(rusqlite::params_from_iter(params.iter()), |row| row.get::<_, String>(0))?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    /// Photo-mode days with the same local `MM-DD` in the `limit_years` years before `before_year`, newest year
    /// first. `cover_asset_id` is the day's first item in timeline order.
    pub fn on_this_day_sync(
        &self,
        month_day: &str,
        before_year: i64,
        limit_years: i64,
        scope: &SpaceScope,
    ) -> Result<Vec<MemoryDay>, DomainError> {
        let bytes = month_day.as_bytes();
        let valid = month_day.chars().count() == 5
            && bytes.len() == 5
            && bytes[2] == b'-'
            && bytes[..2].iter().chain(&bytes[3..]).all(u8::is_ascii_digit);
        if !valid {
            return Err(DomainError::validation_failed(
                "month_day must be MM-DD",
                bento_domain::details! {"month_day" => month_day},
            ));
        }
        let oldest = (before_year - limit_years.max(0)).max(0);
        let (from, mut conditions, mut params) = filter_sql(&TimelineFilterSpec::default().in_scope(scope.clone()));
        conditions.push("substr(assets.taken_local, 6, 5) = ?".into());
        params.push(text(month_day));
        conditions.push("substr(assets.taken_local, 1, 4) < ?".into());
        params.push(text(&format!("{before_year:04}")));
        conditions.push("substr(assets.taken_local, 1, 4) >= ?".into());
        params.push(text(&format!("{oldest:04}")));
        let sql = format!(
            "SELECT substr(assets.taken_local, 1, 10) AS day, count(*), max(assets.taken_local || '|' || assets.id) \
             FROM {from} WHERE {} GROUP BY day ORDER BY day DESC",
            conditions.join(" AND ")
        );
        let rows: Vec<(Option<String>, i64, Option<String>)> = self.db.with_conn(|conn| {
            let mut statement = conn.prepare(&sql)?;
            let rows = statement.query_map(rusqlite::params_from_iter(params.iter()), |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })?;
        let mut days = Vec::new();
        for (value, count, cover) in rows {
            let Some(value) = value.filter(|value| !value.is_empty()) else {
                continue;
            };
            let year: i64 = value.get(..4).and_then(|year| year.parse().ok()).unwrap_or(before_year);
            let cover = cover.unwrap_or_default();
            days.push(MemoryDay {
                years_ago: before_year - year,
                cursor: prefix_cursor(&value),
                day: value,
                count,
                cover_asset_id: cover.split_once('|').map(|(_, id)| id.to_string()).unwrap_or_default(),
            });
        }
        Ok(days)
    }
}

/// Sorts after every character of a `taken_local` value: `prefix + PREFIX_END` is past all values of the prefix.
pub const PREFIX_END: &str = "\x7f";

/// The smallest string greater than every `taken_local` starting with `prefix` (a full value included).
pub fn prefix_upper_bound(prefix: &str) -> String {
    format!("{prefix}{PREFIX_END}")
}

/// A cursor whose first page starts with the newest item of `prefix` (`YYYY-MM` month, `YYYY-MM-DD` day).
pub fn prefix_cursor(prefix: &str) -> String {
    encode_timeline_cursor(Some(&prefix_upper_bound(prefix)), "")
}

/// `k.` + unpadded urlsafe base64 of the compact JSON `[taken_local, asset_id]`.
pub fn encode_timeline_cursor(taken_local: Option<&str>, asset_id: &str) -> String {
    let value = JsonValue::Array(vec![
        taken_local
            .map(|value| JsonValue::String(value.to_string()))
            .unwrap_or(JsonValue::Null),
        JsonValue::String(asset_id.to_string()),
    ]);
    let raw = dump_json(&value, JsonDumpStyle::COMPACT);
    format!(
        "k.{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw.as_bytes())
    )
}

fn invalid_cursor(cursor: &str) -> DbError {
    DbError::Domain(DomainError::validation_failed(
        "Invalid timeline cursor",
        bento_domain::details! {"cursor" => cursor},
    ))
}

/// `(taken_local, id)` of a `k.` cursor; anything else is rejected (no legacy offsets).
pub fn decode_timeline_cursor(cursor: Option<&str>) -> Result<Option<(Option<String>, String)>, DbError> {
    let Some(cursor) = cursor.filter(|cursor| !cursor.trim().is_empty()) else {
        return Ok(None);
    };
    let Some(token) = cursor.strip_prefix("k.") else {
        return Err(invalid_cursor(cursor));
    };
    let decoded = base64::engine::general_purpose::URL_SAFE_PAD_INDIFFERENT
        .decode(token.trim_end_matches('=').as_bytes())
        .map_err(|_| invalid_cursor(cursor))?;
    let value: JsonValue = serde_json::from_slice(&decoded).map_err(|_| invalid_cursor(cursor))?;
    let JsonValue::Array(items) = value else {
        return Err(invalid_cursor(cursor));
    };
    match items.as_slice() {
        [JsonValue::Null, JsonValue::String(asset_id)] => Ok(Some((None, asset_id.clone()))),
        [JsonValue::String(taken_local), JsonValue::String(asset_id)] => {
            Ok(Some((Some(taken_local.clone()), asset_id.clone())))
        }
        _ => Err(invalid_cursor(cursor)),
    }
}

/// Rows after the keyset position in `taken_local DESC, id DESC` order (NULL capture times sort last).
fn before(taken_local: Option<&str>, asset_id: &str) -> (String, Vec<Value>) {
    match taken_local {
        None => (
            "(assets.taken_local IS NULL AND assets.id < ?)".into(),
            vec![text(asset_id)],
        ),
        Some(taken_local) => (
            "(assets.taken_local < ? OR (assets.taken_local = ? AND assets.id < ?) OR assets.taken_local IS NULL)"
                .into(),
            vec![text(taken_local), text(taken_local), text(asset_id)],
        ),
    }
}

/// `(tables, conditions, params)` of a timeline filter; the conditions keep it inside the filter's space.
fn filter_sql(spec: &TimelineFilterSpec) -> (String, Vec<String>, Vec<Value>) {
    let mut conditions = vec!["assets.deleted_at IS NULL".to_string()];
    let mut params = Vec::new();
    let mut joins = String::new();
    // An album or a device already narrows the rows; the other filters read the whole space.
    let (hint, space) = if spec.kind.valued() {
        (String::new(), in_scope("assets", "assets", &spec.scope))
    } else {
        by_space("assets", &spec.scope)
    };
    conditions.push(space);
    if spec.kind != TimelineFilter::Album {
        // An album shows every member, whatever its mode.
        conditions.push("assets.mode = ?".into());
        params.push(text(AssetMode::Photos.as_str()));
    }
    let value = spec.value.clone().unwrap_or_default();
    match spec.kind {
        TimelineFilter::Favorites => conditions.push("assets.favorite = 1".into()),
        TimelineFilter::Videos => {
            conditions.push("assets.kind = ?".into());
            params.push(text(AssetKind::Video.as_str()));
        }
        TimelineFilter::Screenshots => {
            conditions.push("assets.media_subtype = ?".into());
            params.push(text(MediaSubtype::Screenshot.as_str()));
        }
        TimelineFilter::Motion => {
            conditions.push("assets.media_subtype = ?".into());
            params.push(text(MediaSubtype::MotionPhoto.as_str()));
        }
        TimelineFilter::Album => {
            joins.push_str(" JOIN album_assets ON album_assets.asset_id = assets.id");
            conditions.push("album_assets.album_id = ?".into());
            params.push(Value::Text(value));
        }
        TimelineFilter::Device => {
            conditions.push(
                "assets.id IN (SELECT asset_sources.asset_id FROM asset_sources WHERE asset_sources.device_id = ?)"
                    .into(),
            );
            params.push(Value::Text(value));
        }
        // The latest grouping (`face_groups`): the People routes regroup before they answer.
        TimelineFilter::Person => {
            conditions.push(
                "assets.id IN (SELECT face_groups.asset_id FROM face_groups WHERE face_groups.group_id = ?)".into(),
            );
            params.push(Value::Text(value));
        }
        TimelineFilter::All => {}
    }
    (format!("assets{hint}{joins}"), conditions, params)
}

/// One page of the timeline, newest first, after `keyset`.
fn timeline_sql(
    filter: &TimelineFilterSpec,
    keyset: Option<&(Option<String>, String)>,
    limit: i64,
) -> (String, Vec<Value>) {
    let (from, mut conditions, mut params) = filter_sql(filter);
    if let Some((taken_local, asset_id)) = keyset {
        let (clause, values) = before(taken_local.as_deref(), asset_id);
        conditions.push(clause);
        params.extend(values);
    }
    params.push(Value::Integer(limit));
    let sql = format!(
        "SELECT assets.id, assets.taken_local, assets.created_at FROM {from} WHERE {} \
         ORDER BY assets.taken_local DESC, assets.id DESC LIMIT ?",
        conditions.join(" AND ")
    );
    (sql, params)
}

fn month_index_sql(filter: &TimelineFilterSpec) -> (String, Vec<Value>) {
    let (from, mut conditions, params) = filter_sql(filter);
    conditions.push("assets.taken_local IS NOT NULL".into());
    let sql = format!(
        "SELECT substr(assets.taken_local, 1, 7) AS month, count(*) FROM {from} WHERE {} \
         GROUP BY month ORDER BY month DESC",
        conditions.join(" AND ")
    );
    (sql, params)
}

/// Parameters: the mode and the limit.
fn recent_sql(favorite_only: bool, scope: &SpaceScope) -> String {
    let (hint, space) = by_space("assets", scope);
    let favorite = if favorite_only { " AND assets.favorite IS 1" } else { "" };
    select_assets(&format!(
        "{hint} WHERE assets.mode = ? AND assets.deleted_at IS NULL AND {space}{favorite} \
         ORDER BY assets.updated_at DESC, assets.id DESC LIMIT ?"
    ))
}

fn day_of(taken_local: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(taken_local.get(..10)?, "%Y-%m-%d").ok()
}

#[async_trait]
impl AssetRepositoryPort for SQLiteAssetRepository {
    async fn next_id(&self) -> Result<String, DomainError> {
        Ok(new_id("asset"))
    }

    async fn get(&self, asset_id: &str) -> Result<Option<Asset>, DomainError> {
        Ok(self.get_sync(asset_id)?)
    }

    async fn get_by_sha256(&self, sha256: &str) -> Result<Option<Asset>, DomainError> {
        Ok(self.get_by_sha256_sync(sha256)?)
    }

    async fn add(&self, asset: &Asset) -> Result<(), DomainError> {
        Ok(self.add_sync(asset)?)
    }

    async fn save(&self, asset: &Asset) -> Result<(), DomainError> {
        Ok(self.save_sync(asset)?)
    }

    async fn advance_processing_state(
        &self,
        asset_id: &str,
        state: ProcessingState,
        at: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        Ok(self.advance_processing_state_sync(asset_id, state, at)?)
    }

    async fn set_thumbhash(&self, asset_id: &str, thumbhash: &str, at: DateTime<Utc>) -> Result<bool, DomainError> {
        Ok(self.set_thumbhash_sync(asset_id, thumbhash, at)?)
    }

    async fn replace_with_edit(
        &self,
        old_id: &str,
        new_id: &str,
        filename: &str,
        at: DateTime<Utc>,
    ) -> Result<Option<EditReplacement>, DomainError> {
        Ok(self.replace_with_edit_sync(old_id, new_id, filename, at)?)
    }

    async fn get_by_sha256_any(&self, sha256: &str, space_id: &str) -> Result<Option<Asset>, DomainError> {
        Ok(self.get_by_sha256_any_sync(sha256, space_id)?)
    }

    async fn spaces_of(&self, asset_ids: &[String]) -> Result<BTreeSet<String>, DomainError> {
        Ok(self.spaces_of_sync(asset_ids)?)
    }

    async fn names_in_folder(&self, folder_id: Option<&str>, space_id: &str) -> Result<HashSet<String>, DomainError> {
        Ok(self.names_in_folder_sync(folder_id, space_id)?)
    }

    async fn list_photos_timeline(
        &self,
        filter: &TimelineFilterSpec,
        cursor: Option<&str>,
        limit: i64,
    ) -> Result<(Vec<TimelineGroup>, Option<String>), DomainError> {
        Ok(self.list_photos_timeline_sync(filter, cursor, limit)?)
    }

    async fn photos_month_index(&self, filter: &TimelineFilterSpec) -> Result<Vec<TimelineMonth>, DomainError> {
        Ok(self.photos_month_index_sync(filter)?)
    }

    async fn photo_ids_in_range(
        &self,
        filter: &TimelineFilterSpec,
        local_from: Option<&str>,
        local_to: Option<&str>,
        limit: i64,
    ) -> Result<Vec<String>, DomainError> {
        Ok(self.photo_ids_in_range_sync(filter, local_from, local_to, limit)?)
    }

    async fn on_this_day(
        &self,
        month_day: &str,
        before_year: i64,
        limit_years: i64,
        scope: &SpaceScope,
    ) -> Result<Vec<MemoryDay>, DomainError> {
        self.on_this_day_sync(month_day, before_year, limit_years, scope)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::test_support::{SHA, make_asset, make_named_asset, migrated_database, now, query_plan};
    use bento_domain::spaces::PERSONAL_SPACE_ID;

    fn photo(id: &str, taken_local: Option<&str>) -> Asset {
        let mut asset = make_named_asset(
            id,
            &format!("{id}.jpg"),
            &format!("{id:0>64}"),
            None,
            AssetKind::Image,
            AssetMode::Photos,
        );
        asset.metadata.taken_local = taken_local.map(str::to_string);
        asset
    }

    fn all() -> TimelineFilterSpec {
        TimelineFilterSpec::default()
    }

    #[tokio::test]
    async fn asset_repository_crud_and_logical_delete() {
        let (_dir, db) = migrated_database();
        let assets = SQLiteAssetRepository::new(db);
        let asset = make_asset("asset_1", SHA, None, AssetKind::Pdf, AssetMode::Drive);
        assets.add(&asset).await.unwrap();
        assert_eq!(assets.get("asset_1").await.unwrap(), Some(asset.clone()));
        assert_eq!(assets.get_by_sha256(SHA).await.unwrap(), Some(asset.clone()));

        let renamed = asset.rename("renamed.pdf", now()).unwrap();
        assets.save(&renamed).await.unwrap();
        assert_eq!(assets.get("asset_1").await.unwrap().unwrap().filename, "renamed.pdf");

        assets.save(&renamed.mark_deleted(now())).await.unwrap();
        assert_eq!(assets.get("asset_1").await.unwrap(), None);
        assert_eq!(assets.get_by_sha256(SHA).await.unwrap(), None);
        assert!(
            assets
                .get_by_sha256_any(SHA, PERSONAL_SPACE_ID)
                .await
                .unwrap()
                .is_some()
        );
        assert!(assets.get_by_sha256_any(SHA, "spc_other").await.unwrap().is_none());
        assert!(
            assets
                .names_in_folder(None, PERSONAL_SPACE_ID)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn job_results_change_only_their_own_field() {
        let (_dir, db) = migrated_database();
        let assets = SQLiteAssetRepository::new(db.clone());
        let stored = |id: &str| {
            db.with_conn(|conn| {
                let sql = select_assets("WHERE assets.id = ?");
                query_model::<AssetModel>(conn, &sql, &[text(id)])?
                    .as_ref()
                    .map(asset_from_model)
                    .transpose()
            })
            .unwrap()
        };
        let later = now() + chrono::Duration::minutes(5);
        let mut asset = photo("asset_1", Some("2026-03-02T10:00:00.000000"));
        asset.processing_state = ProcessingState::OcrPending;
        asset.favorite = true;
        asset.deleted_at = Some(now()); // a trashed asset still ends its processing
        assets.add(&asset).await.unwrap();

        assert!(
            assets
                .advance_processing_state("asset_1", ProcessingState::OcrReady, later)
                .await
                .unwrap()
        );
        assert!(assets.set_thumbhash("asset_1", "aGFzaA==", later).await.unwrap());
        asset.processing_state = ProcessingState::OcrReady;
        asset.metadata.thumbhash = Some("aGFzaA==".into());
        asset.updated_at = later;
        assert_eq!(stored("asset_1"), Some(asset.clone()));

        // Another job got further: its state and its time stay.
        assert!(
            assets
                .advance_processing_state("asset_1", ProcessingState::ThumbnailReady, now())
                .await
                .unwrap()
        );
        assert_eq!(stored("asset_1"), Some(asset));

        // A purged asset is not created again.
        assert!(
            !assets
                .advance_processing_state("purged", ProcessingState::OcrReady, later)
                .await
                .unwrap()
        );
        assert!(!assets.set_thumbhash("purged", "aGFzaA==", later).await.unwrap());
        assert_eq!(stored("purged"), None);
    }

    #[tokio::test]
    async fn replace_with_edit_changes_only_the_inherited_fields() {
        let (_dir, db) = migrated_database();
        let assets = SQLiteAssetRepository::new(db.clone());
        let stored = |id: &str| {
            db.with_conn(|conn| {
                let sql = select_assets("WHERE assets.id = ?");
                query_model::<AssetModel>(conn, &sql, &[text(id)])?
                    .as_ref()
                    .map(asset_from_model)
                    .transpose()
            })
            .unwrap()
        };
        let later = now() + chrono::Duration::minutes(5);
        let mut old = photo("asset_old", Some("2025-07-01T09:00:00.000000"));
        old.favorite = true;
        old.placement = Placement::Manual;
        old.filename = "IMG_1.jpg".to_string();
        old.metadata.taken_at = Some(now() - chrono::Duration::days(200));
        old.metadata.taken_offset_min = Some(-300);
        assets.add(&old).await.unwrap();
        let mut new = photo("asset_new", Some("2026-03-02T10:00:00.000000"));
        new.filename = "IMG_1 (2).jpg".to_string();
        new.processing_state = ProcessingState::Indexed; // its jobs finished after the caller read it
        new.metadata.thumbhash = Some("aGFzaA==".into());
        new.metadata.width = Some(4000);
        assets.add(&new).await.unwrap();

        let replaced = assets
            .replace_with_edit("asset_old", "asset_new", "IMG_1.jpg", later)
            .await
            .unwrap()
            .unwrap();

        let mut expected = new.clone();
        expected.folder_id = old.folder_id.clone();
        expected.favorite = true;
        expected.placement = Placement::Manual;
        expected.filename = "IMG_1.jpg".to_string();
        expected.metadata.taken_at = old.metadata.taken_at;
        expected.metadata.taken_offset_min = old.metadata.taken_offset_min;
        expected.metadata.taken_local = old.metadata.taken_local.clone();
        expected.metadata.taken_source = old.metadata.taken_source;
        expected.updated_at = later;
        assert_eq!(
            replaced,
            EditReplacement {
                asset: expected.clone(),
                trashed_old: true
            }
        );
        assert_eq!(stored("asset_new"), Some(expected));
        let mut trashed = old.clone();
        trashed.deleted_at = Some(later);
        trashed.replaced_by = Some("asset_new".to_string());
        trashed.updated_at = later;
        assert_eq!(stored("asset_old"), Some(trashed.clone()));

        // Again, with the old one already in the trash: nothing moves.
        let again = assets
            .replace_with_edit(
                "asset_old",
                "asset_new",
                "IMG_1.jpg",
                later + chrono::Duration::minutes(1),
            )
            .await
            .unwrap()
            .unwrap();
        assert!(!again.trashed_old);
        assert_eq!(stored("asset_old"), Some(trashed));

        // A purged asset on either side changes nothing and creates nothing.
        assert_eq!(
            assets
                .replace_with_edit("asset_old", "purged", "IMG_1.jpg", later)
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            assets
                .replace_with_edit("purged", "asset_new", "x.jpg", later)
                .await
                .unwrap(),
            None
        );
        assert_eq!(stored("purged"), None);
        assert_eq!(stored("asset_new").unwrap().filename, "IMG_1.jpg");
    }

    #[test]
    fn photo_listings_keep_their_index_in_every_space() {
        let (_dir, db) = migrated_database();
        let plan = |(sql, params): (String, Vec<Value>)| query_plan(&db, &sql, &params);
        let recent = |scope: &SpaceScope| {
            let params = [text(AssetMode::Drive.as_str()), Value::Integer(10)];
            query_plan(&db, &recent_sql(false, scope), &params)
        };
        let position = (Some("2026-03-02T10:00:00.000000".to_string()), "a1".to_string());

        // The personal space: the listing index drives, already in order; shared rows come from an index of their own.
        for keyset in [None, Some(&position)] {
            let page = plan(timeline_sql(&all(), keyset, 50));
            assert!(page.contains("SEARCH assets USING INDEX ix_assets_timeline"), "{page}");
            assert!(
                page.contains("SEARCH shared USING COVERING INDEX ix_assets_space_id"),
                "{page}"
            );
            assert!(!page.contains("SCAN assets") && !page.contains("TEMP B-TREE"), "{page}");
        }
        let months = plan(month_index_sql(&all()));
        assert!(
            months.contains("SEARCH assets USING COVERING INDEX ix_assets_timeline"),
            "{months}"
        );
        assert!(!months.contains("SCAN assets"), "{months}");
        let drive = recent(&SpaceScope::default());
        assert!(
            drive.contains("SEARCH assets USING INDEX ix_assets_mode_deleted"),
            "{drive}"
        );

        // One shared space reads its own rows only.
        let family = SpaceScope::one("spc_a");
        let filter = TimelineFilterSpec {
            scope: family.clone(),
            ..all()
        };
        for shared in [
            plan(timeline_sql(&filter, None, 50)),
            plan(month_index_sql(&filter)),
            recent(&family),
        ] {
            assert!(
                shared.contains("SEARCH assets USING INDEX ix_assets_space_id"),
                "{shared}"
            );
        }
    }

    #[tokio::test]
    async fn timeline_pages_by_keyset_and_groups_by_local_day() {
        let (_dir, db) = migrated_database();
        let assets = SQLiteAssetRepository::new(db);
        for (id, local) in [
            ("a1", Some("2026-03-02T10:00:00.000000")),
            ("a2", Some("2026-03-02T09:00:00.000000")),
            ("a3", Some("2026-02-01T09:00:00.000000")),
            ("a4", None),
        ] {
            assets.add(&photo(id, local)).await.unwrap();
        }
        let (groups, cursor) = assets.list_photos_timeline(&all(), None, 2).await.unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].asset_ids, vec!["a1", "a2"]);
        assert_eq!(groups[0].day, NaiveDate::from_ymd_opt(2026, 3, 2).unwrap());
        let (groups, cursor) = assets.list_photos_timeline(&all(), cursor.as_deref(), 2).await.unwrap();
        assert_eq!(
            groups
                .iter()
                .flat_map(|group| group.asset_ids.clone())
                .collect::<Vec<_>>(),
            vec!["a3", "a4"]
        );
        assert_eq!(groups[1].day, now().date_naive());
        assert_eq!(cursor, None);

        let months = assets.photos_month_index(&all()).await.unwrap();
        assert_eq!(
            months
                .iter()
                .map(|month| (month.month.as_str(), month.count))
                .collect::<Vec<_>>(),
            vec![("2026-03", 2), ("2026-02", 1)]
        );
        let (from_month, _) = assets
            .list_photos_timeline(&all(), Some(&months[1].first_cursor), 10)
            .await
            .unwrap();
        assert_eq!(from_month[0].asset_ids, vec!["a3"]);

        let ids = assets
            .photo_ids_in_range(&all(), Some("2026-03"), None, 10)
            .await
            .unwrap();
        assert_eq!(ids, vec!["a1", "a2"]);
        assert!(assets.list_photos_timeline(&all(), Some("12"), 2).await.is_err());
    }

    #[test]
    fn cursors_keep_their_encoding() {
        assert_eq!(
            encode_timeline_cursor(Some("2026-01-01T00:00:00.000000"), "a"),
            "k.WyIyMDI2LTAxLTAxVDAwOjAwOjAwLjAwMDAwMCIsImEiXQ"
        );
        assert_eq!(
            prefix_cursor("2026-03"),
            encode_timeline_cursor(Some("2026-03\u{7f}"), "")
        );
        assert!(prefix_cursor("2026-03").starts_with("k.WyIyMDI2LTAzXHUwMDdmIiwiIl0"));
        let decoded = decode_timeline_cursor(Some(&encode_timeline_cursor(None, "x"))).unwrap();
        assert_eq!(decoded, Some((None, "x".to_string())));
        assert_eq!(decode_timeline_cursor(Some("  ")).unwrap(), None);
    }

    #[tokio::test]
    async fn on_this_day_lists_previous_years() {
        let (_dir, db) = migrated_database();
        let assets = SQLiteAssetRepository::new(db);
        assets
            .add(&photo("old", Some("2024-12-08T10:00:00.000000")))
            .await
            .unwrap();
        assets
            .add(&photo("older", Some("2023-12-08T11:00:00.000000")))
            .await
            .unwrap();
        assets
            .add(&photo("this_year", Some("2026-12-08T10:00:00.000000")))
            .await
            .unwrap();
        let days = assets
            .on_this_day("12-08", 2026, 10, &SpaceScope::default())
            .await
            .unwrap();
        assert_eq!(
            days.iter()
                .map(|day| (day.years_ago, day.cover_asset_id.as_str()))
                .collect::<Vec<_>>(),
            vec![(2, "old"), (3, "older")]
        );
        assert!(
            assets
                .on_this_day("1208", 2026, 10, &SpaceScope::default())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn recent_assets_are_live_ones_of_a_mode_newest_first() {
        let (_dir, db) = migrated_database();
        let assets = SQLiteAssetRepository::new(db);
        let at = |minutes: i64| now() + chrono::Duration::minutes(minutes);
        let drive = |id: &str, minutes: i64| {
            let mut asset = make_asset(id, &format!("{:0>64}", minutes), None, AssetKind::Pdf, AssetMode::Drive);
            asset.updated_at = at(minutes);
            asset
        };
        assets.add(&drive("asset_old", 1)).await.unwrap();
        let mut starred = drive("asset_star", 2);
        starred.favorite = true;
        assets.add(&starred).await.unwrap();
        assets.add(&drive("asset_new", 3)).await.unwrap();
        assets.add(&drive("asset_gone", 4).mark_deleted(at(4))).await.unwrap();
        let mut photo = make_asset(
            "asset_photo",
            &"f".repeat(64),
            None,
            AssetKind::Image,
            AssetMode::Photos,
        );
        photo.updated_at = at(5);
        photo.favorite = true;
        assets.add(&photo).await.unwrap();

        let ids = |list: Vec<Asset>| list.into_iter().map(|asset| asset.id).collect::<Vec<_>>();
        assert_eq!(
            ids(assets
                .list_recent_sync(AssetMode::Drive, 10, false, &SpaceScope::default())
                .unwrap()),
            ["asset_new", "asset_star", "asset_old"]
        );
        assert_eq!(
            ids(assets
                .list_recent_sync(AssetMode::Drive, 1, false, &SpaceScope::default())
                .unwrap()),
            ["asset_new"]
        );
        assert_eq!(
            ids(assets
                .list_recent_sync(AssetMode::Drive, 0, true, &SpaceScope::default())
                .unwrap()),
            ["asset_star"]
        );
        assert_eq!(
            ids(assets
                .list_recent_sync(AssetMode::Photos, 10, true, &SpaceScope::default())
                .unwrap()),
            ["asset_photo"]
        );
    }
}

#[async_trait]
impl bento_ports::indexing::IndexableAssetsPort for SQLiteAssetRepository {
    async fn list_live(&self, after_id: Option<&str>, limit: i64) -> Result<Vec<Asset>, DomainError> {
        Ok(SQLiteAssetRepository::list_live(self, after_id, limit)?)
    }
}

#[async_trait]
impl bento_ports::indexing::PeerAssetsLookupPort for SQLiteAssetRepository {
    async fn get_many(&self, asset_ids: &[String]) -> Result<HashMap<String, Asset>, DomainError> {
        Ok(SQLiteAssetRepository::get_many(self, asset_ids)?)
    }
}

#[async_trait]
impl bento_ports::drive_paths::AssetTreeQueryPort for SQLiteAssetRepository {
    async fn get_many(&self, asset_ids: &[String]) -> Result<HashMap<String, Asset>, DomainError> {
        Ok(SQLiteAssetRepository::get_many(self, asset_ids)?)
    }

    async fn get_many_by_sha256(
        &self,
        sha256s: &[String],
        scope: &SpaceScope,
    ) -> Result<HashMap<String, Asset>, DomainError> {
        Ok(SQLiteAssetRepository::get_many_by_sha256(self, sha256s, scope)?)
    }

    async fn list_in_folders(
        &self,
        folder_ids: &[Option<String>],
        limit: Option<i64>,
        scope: &SpaceScope,
    ) -> Result<Vec<Asset>, DomainError> {
        Ok(SQLiteAssetRepository::list_in_folders(self, folder_ids, limit, scope)?)
    }
}

#[async_trait]
impl bento_ports::repositories::RecentAssetsPort for SQLiteAssetRepository {
    async fn list_recent(
        &self,
        mode: AssetMode,
        limit: i64,
        favorite_only: bool,
        scope: &SpaceScope,
    ) -> Result<Vec<Asset>, DomainError> {
        Ok(self.list_recent_sync(mode, limit, favorite_only, scope)?)
    }
}

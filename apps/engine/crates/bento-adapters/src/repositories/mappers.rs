//! Row models to domain entities and back.
//!
//! `*_to_model` builds the full row; the `*_UNMAPPED` lists name the columns the mapper leaves unset, which
//! `session.merge` therefore keeps (use `Session::merge_model_without`).

use std::collections::HashMap;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use rusqlite::Connection;
use rusqlite::types::Value;
use serde_json::{Map, Value as JsonValue};

use bento_domain::asset_sources::{AssetSource, AssetSourceKind};
use bento_domain::assets::{Asset, AssetKind, AssetMetadata, AssetMode, AssetOrigin, MediaSubtype, ProcessingState};
use bento_domain::devices::{Device, DevicePlatform};
use bento_domain::drive::Folder;
use bento_domain::jobs::{Job, JobStatus, JobType};
use bento_domain::manifest::{ManifestEntityType, ManifestEvent, ManifestEventType};
use bento_domain::media_buckets::BucketKind;
use bento_domain::photo_layout::Placement;
use bento_domain::photo_time::CaptureSource;
use bento_domain::photos::Album;
use bento_domain::security::{EncryptionMetadata, EncryptionMode};
use bento_domain::spaces::PERSONAL_SPACE_ID;
use bento_domain::storage::{BlobKind, BlobPart, BlobRef, StorageBackend};

use crate::db::engine::{DbError, Session};
use crate::db::models::{
    AlbumModel, AssetModel, AssetSourceModel, BlobPartModel, BlobRefModel, DeviceModel, FolderModel, JobModel,
    ManifestEventModel, Model, query_models,
};
use crate::repositories::batching::{chunks, in_condition};

/// Columns `asset_to_model` leaves unset (kept by `merge`).
pub const ASSET_UNMAPPED: &[&str] = &["added_by_user_id", "deleted_by_user_id"];
/// Columns `folder_to_model` leaves unset.
pub const FOLDER_UNMAPPED: &[&str] = &["added_by_user_id", "deleted_by_user_id"];
/// Columns `album_to_model` leaves unset.
pub const ALBUM_UNMAPPED: &[&str] = &["added_by_user_id", "deleted_by_user_id"];
/// Columns `blob_ref_to_model` leaves unset.
pub const BLOB_REF_UNMAPPED: &[&str] = &["remote_deleted_at"];

/// Every stored datetime is UTC already; kept so callers state the conversion.
pub fn aware(value: Option<DateTime<Utc>>) -> Option<DateTime<Utc>> {
    value
}

pub fn require_aware(value: DateTime<Utc>) -> DateTime<Utc> {
    value
}

/// Synced values from a newer peer may be unknown here: they read as absent.
pub fn enum_or_none<E: FromStr>(value: Option<&str>) -> Option<E> {
    value.and_then(|raw| raw.parse().ok())
}

fn required_enum<E: FromStr>(value: &str, what: &str) -> Result<E, DbError> {
    value
        .parse()
        .map_err(|_| DbError::invalid(format!("unknown {what} {value:?}")))
}

fn json_object(value: Option<&JsonValue>) -> Option<Map<String, JsonValue>> {
    match value {
        Some(JsonValue::Object(map)) => Some(map.clone()),
        _ => None,
    }
}

pub fn asset_from_model(model: &AssetModel) -> Result<Asset, DbError> {
    Ok(Asset {
        id: model.id.clone(),
        // A kind of a newer version is a file like any other here, and the row keeps it.
        kind: model.kind.parse().unwrap_or(AssetKind::Other),
        mode: required_enum::<AssetMode>(&model.mode, "asset mode")?,
        folder_id: model.folder_id.clone(),
        filename: model.filename.clone(),
        metadata: AssetMetadata {
            original_filename: model.original_filename.clone(),
            mime_type: model.mime_type.clone(),
            size_bytes: model.size_bytes,
            sha256: model.sha256.clone(),
            taken_at: model.taken_at,
            exif: json_object(model.exif_json.as_ref()),
            taken_offset_min: model.taken_offset_min,
            taken_local: model.taken_local.clone(),
            taken_source: enum_or_none::<CaptureSource>(model.taken_source.as_deref()),
            width: model.width,
            height: model.height,
            duration_ms: model.duration_ms,
            gps_lat: model.gps_lat,
            gps_lon: model.gps_lon,
            camera_make: model.camera_make.clone(),
            camera_model: model.camera_model.clone(),
            media_subtype: enum_or_none::<MediaSubtype>(model.media_subtype.as_deref()),
            motion_video_bytes: model.motion_video_bytes,
            thumbhash: model.thumbhash.clone(),
        },
        processing_state: required_enum::<ProcessingState>(&model.processing_state, "processing state")?,
        favorite: model.favorite,
        created_at: model.created_at,
        updated_at: model.updated_at,
        deleted_at: model.deleted_at,
        // Unknown values read as unknown provenance, which keeps the asset out of AI indexing.
        origin: enum_or_none::<AssetOrigin>(model.origin.as_deref()),
        placement: enum_or_none::<Placement>(Some(model.placement.as_str())).unwrap_or(Placement::Auto),
        rotation: if [0, 90, 180, 270].contains(&model.rotation) {
            model.rotation
        } else {
            0
        },
        replaced_by: model.replaced_by.clone(),
        space_id: non_empty_space(&model.space_id),
    })
}

fn non_empty_space(space_id: &str) -> String {
    if space_id.is_empty() {
        PERSONAL_SPACE_ID.to_string()
    } else {
        space_id.to_string()
    }
}

pub fn asset_to_model(asset: &Asset) -> AssetModel {
    let metadata = &asset.metadata;
    AssetModel {
        id: asset.id.clone(),
        kind: asset.kind.as_str().to_string(),
        mode: asset.mode.as_str().to_string(),
        folder_id: asset.folder_id.clone(),
        filename: asset.filename.clone(),
        original_filename: metadata.original_filename.clone(),
        mime_type: metadata.mime_type.clone(),
        size_bytes: metadata.size_bytes,
        sha256: metadata.sha256.clone(),
        taken_at: metadata.taken_at,
        exif_json: metadata.exif.clone().map(JsonValue::Object),
        processing_state: asset.processing_state.as_str().to_string(),
        favorite: asset.favorite,
        created_at: asset.created_at,
        updated_at: asset.updated_at,
        deleted_at: asset.deleted_at,
        origin: asset.origin.map(|origin| origin.as_str().to_string()),
        taken_offset_min: metadata.taken_offset_min,
        taken_local: metadata.taken_local.clone(),
        taken_source: metadata.taken_source.map(|source| source.as_str().to_string()),
        width: metadata.width,
        height: metadata.height,
        duration_ms: metadata.duration_ms,
        gps_lat: metadata.gps_lat,
        gps_lon: metadata.gps_lon,
        camera_make: metadata.camera_make.clone(),
        camera_model: metadata.camera_model.clone(),
        media_subtype: metadata.media_subtype.map(|subtype| subtype.as_str().to_string()),
        motion_video_bytes: metadata.motion_video_bytes,
        thumbhash: metadata.thumbhash.clone(),
        placement: asset.placement.as_str().to_string(),
        rotation: asset.rotation,
        replaced_by: asset.replaced_by.clone(),
        space_id: asset.space_id.clone(),
        added_by_user_id: None,
        deleted_by_user_id: None,
    }
}

/// None for a row whose `kind` this version does not know (synced from a newer peer).
pub fn asset_source_from_model(model: &AssetSourceModel) -> Option<AssetSource> {
    let kind = enum_or_none::<AssetSourceKind>(Some(model.kind.as_str()))?;
    Some(AssetSource {
        asset_id: model.asset_id.clone(),
        device_id: model.device_id.clone(),
        kind,
        label: if model.label.is_empty() {
            None
        } else {
            Some(model.label.clone())
        },
        bucket_kind: enum_or_none::<BucketKind>(model.bucket_kind.as_deref()),
        added_at: model.added_at,
    })
}

pub fn asset_source_to_model(source: &AssetSource) -> AssetSourceModel {
    AssetSourceModel {
        asset_id: source.asset_id.clone(),
        device_id: source.device_id.clone(),
        kind: source.kind.as_str().to_string(),
        label: source.label.clone().unwrap_or_default(),
        bucket_kind: source.bucket_kind.map(|kind| kind.as_str().to_string()),
        added_at: source.added_at,
    }
}

pub fn folder_from_model(model: &FolderModel) -> Folder {
    Folder {
        id: model.id.clone(),
        name: model.name.clone(),
        parent_id: model.parent_id.clone(),
        created_at: model.created_at,
        updated_at: model.updated_at,
        deleted_at: model.deleted_at,
        space_id: non_empty_space(&model.space_id),
        pin_position: model.pin_position,
    }
}

pub fn folder_to_model(folder: &Folder) -> FolderModel {
    FolderModel {
        id: folder.id.clone(),
        name: folder.name.clone(),
        parent_id: folder.parent_id.clone(),
        created_at: folder.created_at,
        updated_at: folder.updated_at,
        deleted_at: folder.deleted_at,
        space_id: folder.space_id.clone(),
        added_by_user_id: None,
        deleted_by_user_id: None,
        pin_position: folder.pin_position,
    }
}

pub fn album_from_model(model: &AlbumModel, asset_ids: impl IntoIterator<Item = String>) -> Album {
    let mut album = Album {
        id: model.id.clone(),
        title: model.title.clone(),
        asset_ids: asset_ids.into_iter().collect(),
        created_at: model.created_at,
        updated_at: model.updated_at,
        deleted_at: model.deleted_at,
        cover_asset_id: None,
        space_id: non_empty_space(&model.space_id),
    };
    // A cover whose photo left the album (e.g. through sync) no longer counts.
    album.cover_asset_id = model
        .cover_asset_id
        .clone()
        .filter(|cover| album.asset_ids.contains(cover));
    album
}

pub fn album_to_model(album: &Album) -> AlbumModel {
    AlbumModel {
        id: album.id.clone(),
        title: album.title.clone(),
        created_at: album.created_at,
        updated_at: album.updated_at,
        deleted_at: album.deleted_at,
        cover_asset_id: album.cover_asset_id.clone(),
        space_id: album.space_id.clone(),
        added_by_user_id: None,
        deleted_by_user_id: None,
    }
}

pub fn job_from_model(model: &JobModel) -> Result<Job, DbError> {
    Ok(Job {
        id: model.id.clone(),
        type_: required_enum::<JobType>(&model.type_, "job type")?,
        status: required_enum::<JobStatus>(&model.status, "job status")?,
        priority: model.priority,
        payload: json_object(Some(&model.payload_json)).unwrap_or_default(),
        attempts: model.attempts,
        max_attempts: model.max_attempts,
        created_at: model.created_at,
        updated_at: model.updated_at,
        asset_id: model.asset_id.clone(),
        locked_by: model.locked_by.clone(),
        locked_at: model.locked_at,
        run_after: model.run_after,
        error: model.error.clone(),
        abandoned: model.abandoned,
    })
}

pub fn job_to_model(job: &Job) -> JobModel {
    JobModel {
        id: job.id.clone(),
        type_: job.type_.as_str().to_string(),
        status: job.status.as_str().to_string(),
        priority: job.priority,
        payload_json: JsonValue::Object(job.payload.clone()),
        attempts: job.attempts,
        max_attempts: job.max_attempts,
        abandoned: job.abandoned,
        asset_id: job.asset_id.clone(),
        locked_by: job.locked_by.clone(),
        locked_at: job.locked_at,
        run_after: job.run_after,
        error: job.error.clone(),
        created_at: job.created_at,
        updated_at: job.updated_at,
    }
}

pub fn manifest_event_from_model(model: &ManifestEventModel) -> Result<ManifestEvent, DbError> {
    Ok(ManifestEvent {
        id: model.id.clone(),
        type_: required_enum::<ManifestEventType>(&model.type_, "manifest event type")?,
        entity_type: required_enum::<ManifestEntityType>(&model.entity_type, "manifest entity type")?,
        entity_id: model.entity_id.clone(),
        payload: json_object(Some(&model.payload_json)).unwrap_or_default(),
        created_at: model.created_at,
    })
}

/// `blob_ref_from_model`; `parts` are the `blob_parts` rows of this ref (any order).
pub fn blob_ref_from_model(model: &BlobRefModel, parts: &[BlobPartModel]) -> Result<BlobRef, DbError> {
    let mut sorted: Vec<&BlobPartModel> = parts.iter().filter(|part| part.blob_ref_id == model.id).collect();
    sorted.sort_by_key(|part| part.part_index);
    Ok(BlobRef {
        id: model.id.clone(),
        asset_id: model.asset_id.clone(),
        backend: required_enum::<StorageBackend>(&model.backend, "storage backend")?,
        kind: required_enum::<BlobKind>(&model.kind, "blob kind")?,
        object_key: model.object_key.clone(),
        size_bytes: model.size_bytes,
        sha256: model.sha256.clone(),
        chat_id: model.chat_id.clone(),
        message_id: model.message_id.clone(),
        file_id: model.file_id.clone(),
        file_unique_id: model.file_unique_id.clone(),
        encryption: EncryptionMetadata {
            mode: required_enum::<EncryptionMode>(&model.encryption_mode, "encryption mode")?,
            key_id: model.encryption_key_id.clone(),
            nonce: model.encryption_nonce.clone(),
            tag: model.encryption_tag.clone(),
            key_epoch: model.key_epoch,
            format_version: model.format_version,
            cipher_header_sha256: model.cipher_header_sha256.clone(),
        },
        parts: sorted
            .into_iter()
            .map(|part| BlobPart {
                index: part.part_index,
                channel_id: part.channel_id.clone(),
                message_id: part.message_id.clone(),
                size_bytes: part.size_bytes,
            })
            .collect(),
        space_id: non_empty_space(&model.space_id),
    })
}

/// `blob_ref_to_model`: the ref row and its part rows.
pub fn blob_ref_to_model(blob_ref: &BlobRef, created_at: DateTime<Utc>) -> (BlobRefModel, Vec<BlobPartModel>) {
    let model = BlobRefModel {
        id: blob_ref.id.clone(),
        asset_id: blob_ref.asset_id.clone(),
        backend: blob_ref.backend.as_str().to_string(),
        kind: blob_ref.kind.as_str().to_string(),
        object_key: blob_ref.object_key.clone(),
        size_bytes: blob_ref.size_bytes,
        sha256: blob_ref.sha256.clone(),
        chat_id: blob_ref.chat_id.clone(),
        message_id: blob_ref.message_id.clone(),
        file_id: blob_ref.file_id.clone(),
        file_unique_id: blob_ref.file_unique_id.clone(),
        encryption_mode: blob_ref.encryption.mode.as_str().to_string(),
        encryption_key_id: blob_ref.encryption.key_id.clone(),
        encryption_nonce: blob_ref.encryption.nonce.clone(),
        encryption_tag: blob_ref.encryption.tag.clone(),
        created_at,
        key_epoch: blob_ref.encryption.key_epoch,
        format_version: blob_ref.encryption.format_version,
        cipher_header_sha256: blob_ref.encryption.cipher_header_sha256.clone(),
        remote_deleted_at: None,
        space_id: blob_ref.space_id.clone(),
    };
    let parts = blob_ref
        .parts
        .iter()
        .map(|part| BlobPartModel {
            blob_ref_id: blob_ref.id.clone(),
            part_index: part.index,
            channel_id: part.channel_id.clone(),
            message_id: part.message_id.clone(),
            size_bytes: part.size_bytes,
        })
        .collect();
    (model, parts)
}

/// `session.merge(blob_ref_to_model(...))`: upsert the ref (keeping `remote_deleted_at`) and replace its parts
/// (the relationship is `cascade="all, delete-orphan"`).
pub fn merge_blob_ref(session: &mut Session<'_>, blob_ref: &BlobRef, created_at: DateTime<Utc>) -> Result<(), DbError> {
    let (model, parts) = blob_ref_to_model(blob_ref, created_at);
    session.merge_model_without(&model, BLOB_REF_UNMAPPED)?;
    let keep: Vec<i64> = parts.iter().map(|part| part.part_index).collect();
    let stale: Vec<BlobPartModel> = load_blob_parts(session.conn(), &[blob_ref.id.clone()])?
        .into_iter()
        .filter(|part| !keep.contains(&part.part_index))
        .collect();
    for part in &stale {
        session.delete_model(part)?;
    }
    for part in &parts {
        session.merge_model(part)?;
    }
    Ok(())
}

/// The `blob_parts` rows of these refs, by ref then index.
pub fn load_blob_parts(conn: &Connection, blob_ref_ids: &[String]) -> Result<Vec<BlobPartModel>, DbError> {
    let mut found = Vec::new();
    for chunk in chunks(blob_ref_ids) {
        let (condition, params) = in_condition("blob_parts.blob_ref_id", &chunk);
        let sql = format!(
            "{} WHERE {condition} ORDER BY blob_parts.blob_ref_id, blob_parts.part_index",
            BlobPartModel::select_sql()
        );
        found.extend(query_models::<BlobPartModel>(conn, &sql, &params)?);
    }
    Ok(found)
}

/// Whether this version can read a ref: a newer device may sync a kind, backend or encryption it does not know.
fn is_readable(model: &BlobRefModel) -> bool {
    model.kind.parse::<BlobKind>().is_ok()
        && model.backend.parse::<StorageBackend>().is_ok()
        && model.encryption_mode.parse::<EncryptionMode>().is_ok()
}

/// Domain refs for ref rows, loading their parts in one batch (`lazy="selectin"`). Rows this version cannot read are
/// skipped, not an error, so the result may be shorter than `models`: pair it with [`blob_refs_by_id`].
pub fn blob_refs_with_parts(conn: &Connection, models: &[BlobRefModel]) -> Result<Vec<BlobRef>, DbError> {
    let models: Vec<&BlobRefModel> = models.iter().filter(|model| is_readable(model)).collect();
    let ids: Vec<String> = models.iter().map(|model| model.id.clone()).collect();
    let parts = load_blob_parts(conn, &ids)?;
    let mut by_ref: HashMap<&str, Vec<BlobPartModel>> = HashMap::new();
    for part in &parts {
        by_ref.entry(part.blob_ref_id.as_str()).or_default().push(part.clone());
    }
    models
        .iter()
        .map(|model| blob_ref_from_model(model, by_ref.get(model.id.as_str()).map(Vec::as_slice).unwrap_or(&[])))
        .collect()
}

/// [`blob_refs_with_parts`], by id.
pub fn blob_refs_by_id(conn: &Connection, models: &[BlobRefModel]) -> Result<HashMap<String, BlobRef>, DbError> {
    Ok(blob_refs_with_parts(conn, models)?
        .into_iter()
        .map(|blob_ref| (blob_ref.id.clone(), blob_ref))
        .collect())
}

/// One blob ref with its parts, by id.
pub fn load_blob_ref(conn: &Connection, blob_ref_id: &str) -> Result<Option<BlobRef>, DbError> {
    let models = query_models::<BlobRefModel>(
        conn,
        &format!("{} WHERE blob_refs.id = ?", BlobRefModel::select_sql()),
        &[Value::Text(blob_ref_id.to_string())],
    )?;
    Ok(blob_refs_with_parts(conn, &models)?.into_iter().next())
}

pub fn device_from_model(model: &DeviceModel) -> Device {
    Device {
        id: model.id.clone(),
        name: model.name.clone(),
        platform: model.platform.parse().unwrap_or(DevicePlatform::Other),
        public_key: model.public_key.clone(),
        added_at: model.added_at,
        telegram_auth_hash: model.telegram_auth_hash,
        last_seen_at: model.last_seen_at,
        removed_at: model.removed_at,
        current: model.is_current,
        introduced_by: model.introduced_by.clone(),
        first_seen_at: model.first_seen_at,
        reviewed_at: model.reviewed_at,
    }
}

pub fn device_to_model(device: &Device) -> DeviceModel {
    DeviceModel {
        id: device.id.clone(),
        name: device.name.clone(),
        platform: device.platform.as_str().to_string(),
        public_key: device.public_key.clone(),
        telegram_auth_hash: device.telegram_auth_hash,
        added_at: device.added_at,
        last_seen_at: device.last_seen_at,
        removed_at: device.removed_at,
        is_current: device.current,
        introduced_by: device.introduced_by.clone(),
        first_seen_at: device.first_seen_at,
        reviewed_at: device.reviewed_at,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::test_support::{SHA, make_asset, now};
    use bento_domain::assets::{AssetKind, AssetMode};

    #[test]
    fn asset_mapper_round_trips_the_new_fields() {
        let mut asset = make_asset("asset_1", SHA, None, AssetKind::Image, AssetMode::Photos);
        asset.folder_id = Some("folder_1".into());
        asset.rotation = 90;
        asset.placement = Placement::Manual;
        asset.replaced_by = Some("asset_9".into());
        asset.metadata.taken_offset_min = Some(-300);
        asset.metadata.taken_local = Some("2026-11-28T21:30:00.000000".into());
        asset.metadata.width = Some(4000);
        asset.metadata.height = Some(3000);
        asset.metadata.duration_ms = Some(1500);
        asset.metadata.gps_lat = Some(4.6);
        asset.metadata.gps_lon = Some(-74.08);
        asset.metadata.camera_make = Some("Google".into());
        asset.metadata.camera_model = Some("Pixel 9".into());
        asset.metadata.media_subtype = Some(MediaSubtype::MotionPhoto);
        asset.metadata.motion_video_bytes = Some(123456);
        asset.metadata.thumbhash = Some("1QcSHQRnh493V4dIh4eXh1h4kJUI".into());
        assert_eq!(asset_from_model(&asset_to_model(&asset)).unwrap(), asset);
    }

    #[test]
    fn unknown_synced_enum_values_read_as_absent() {
        let mut model = asset_to_model(&make_asset("asset_1", SHA, None, AssetKind::Image, AssetMode::Photos));
        model.media_subtype = Some("hologram".into());
        model.taken_source = Some("future".into());
        model.placement = "weird".into();
        model.rotation = 45;
        let restored = asset_from_model(&model).unwrap();
        assert_eq!(restored.metadata.media_subtype, None);
        assert_eq!(restored.metadata.taken_source, None);
        assert_eq!(restored.placement, Placement::Auto);
        assert_eq!(restored.rotation, 0);

        let source = AssetSourceModel {
            asset_id: "a".into(),
            device_id: "d".into(),
            kind: "carrier_pigeon".into(),
            label: String::new(),
            bucket_kind: None,
            added_at: now(),
        };
        assert!(asset_source_from_model(&source).is_none());
    }

    #[test]
    fn unknown_device_platforms_read_as_other() {
        let model = DeviceModel {
            id: "dev".into(),
            name: "Phone".into(),
            platform: "plan9".into(),
            public_key: "pk".into(),
            telegram_auth_hash: None,
            added_at: now(),
            last_seen_at: None,
            removed_at: None,
            is_current: true,
            introduced_by: None,
            first_seen_at: None,
            reviewed_at: None,
        };
        let device = device_from_model(&model);
        assert_eq!(device.platform, DevicePlatform::Other);
        assert!(device.current);
    }
}

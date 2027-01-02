use std::collections::HashMap;
use std::fmt;

use chrono::{DateTime, Utc};
use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::errors::DomainError;
use crate::str_enum;
use crate::sync_codec::{display_str, eq_int, is_truthy};
use crate::vault::VAULT_HEADER_MARKER;

/// Marker of a shared space's pinned header (`space_rules::HEADER_DOCUMENT_KIND`).
pub const SPACE_HEADER_MARKER: &str = "space-header";

pub const SYNC_BATCH_MARKER: &str = "sync-batch";
pub const SYNC_PROTOCOL_VERSION: i64 = 1;

str_enum! {
    pub enum SyncEntity {
        Folder = "folder",
        Asset = "asset",
        Album = "album",
        AlbumItem = "album_item",
        Blob = "blob",
        Thumbnail = "thumbnail",
        ThumbnailPack = "thumbnail_pack",
        AssetIndex = "asset_index",
        Device = "device",
        AssetSource = "asset_source",
        /// The `space` row of a shared space (shared spaces only).
        Space = "space",
        /// A `member` row of a shared space (shared spaces only).
        Member = "member",
        /// This person's membership of a shared space (personal space only; its `keys` are secret).
        SpaceMembership = "space_membership",
        /// An invitation this person (an owner) opened (personal space only; its `secret` is secret).
        SpaceInvite = "space_invite",
        /// A person found in photos (personal space only). Releases before 0.9 do not know it: its ops travel in
        /// batches of their own, which those releases skip whole.
        Person = "person",
    }
}

/// Fields each entity carries in sync ops: the ones this release reads and writes. Local
/// ops must stay within them; received ops and snapshot states drop fields outside them (a newer peer's additions)
/// instead of rejecting the whole batch or snapshot.
pub const SYNCED_FIELDS: &[(SyncEntity, &[&str])] = &[
    (SyncEntity::Folder, &["name", "parent_id", "created_at", "deleted_at"]),
    (
        SyncEntity::Asset,
        &[
            "kind",
            "mode",
            "folder_id",
            "filename",
            "original_filename",
            "mime_type",
            "size_bytes",
            "sha256",
            "taken_at",
            "exif",
            "favorite",
            "created_at",
            "deleted_at",
            "taken_offset_min",
            "taken_local",
            "taken_source",
            "width",
            "height",
            "duration_ms",
            "gps_lat",
            "gps_lon",
            "camera_make",
            "camera_model",
            "media_subtype",
            "motion_video_bytes",
            "thumbhash",
            "placement",
            "rotation",
            "replaced_by",
        ],
    ),
    (SyncEntity::Album, &["title", "created_at", "deleted_at"]),
    (
        SyncEntity::AlbumItem,
        &["album_id", "asset_id", "created_at", "removed"],
    ),
    (
        SyncEntity::Blob,
        &[
            "asset_id",
            "kind",
            "size_bytes",
            "sha256",
            "encryption_mode",
            "key_epoch",
            "format_version",
            "cipher_header_sha256",
            "parts",
        ],
    ),
    (SyncEntity::Thumbnail, &["asset_id", "blob_id", "width", "height"]),
    (
        SyncEntity::ThumbnailPack,
        &[
            "blob_id",
            "asset_ids",
            "min_taken_local",
            "max_taken_local",
            "entry_count",
            "created_at",
            "deleted_at",
        ],
    ),
    (
        SyncEntity::AssetIndex,
        &[
            "ocr_text",
            "pdf_pages",
            "language",
            "embedding",
            "faces",
            "face_labels",
            "pets",
            "pet_labels",
        ],
    ),
    (
        SyncEntity::Device,
        &[
            "name",
            "platform",
            "public_key",
            "telegram_auth_hash",
            "added_at",
            "removed_at",
        ],
    ),
    (
        SyncEntity::AssetSource,
        &["asset_id", "device_id", "kind", "label", "bucket_kind", "added_at"],
    ),
    (SyncEntity::Space, &["name", "color", "created_at", "deleted_at"]),
    (
        SyncEntity::Member,
        &[
            "name",
            "username",
            "role",
            "sign_pub",
            "box_pub",
            "key_version",
            "added_at",
            "removed_at",
            "left_at",
        ],
    ),
    (
        SyncEntity::SpaceMembership,
        &[
            "layout",
            "owner",
            "name",
            "color",
            "role",
            "joined_at",
            "left_at",
            "left_reason",
            "keys",
        ],
    ),
    (
        SyncEntity::SpaceInvite,
        &[
            "space_id",
            "created_at",
            "expires_at",
            "sync_link",
            "files_link",
            "state",
            "approved_user_id",
            "secret",
        ],
    ),
    (
        SyncEntity::Person,
        &["name", "hidden", "merged_into", "created_at", "deleted_at"],
    ),
];

/// Entities that releases before 0.9 reject (a batch holding one fails whole there): they travel in batches of
/// their own.
pub const NEW_IN_0_9: &[SyncEntity] = &[SyncEntity::Person];

/// Fields of `asset_index` that releases before 0.11 drop: a device that updates reads them again in what it passed.
pub const LATER_INDEX_FIELDS: &[&str] = &["pets", "pet_labels"];

/// The synced fields of `entity`.
pub fn synced_fields(entity: SyncEntity) -> &'static [&'static str] {
    SYNCED_FIELDS
        .iter()
        .find(|(key, _)| *key == entity)
        .map_or(&[], |(_, fields)| fields)
}

/// `fields` without the ones this release does not know (forward compatibility with newer peers).
pub fn known_fields(entity: SyncEntity, fields: &Map<String, Value>) -> Map<String, Value> {
    let allowed = synced_fields(entity);
    fields
        .iter()
        .filter(|(name, _)| allowed.contains(&name.as_str()))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect()
}

str_enum! {
    pub enum SyncOpKind {
        Upsert = "upsert",
        Purge = "purge",
    }
}

str_enum! {
    pub enum SyncMessageKind {
        Batch = "batch",
        Snapshot = "snapshot",
        Keys = "keys",
        Pairing = "pairing",
        Header = "header",
        /// Shared spaces: `space-hello`, `space-grant` and `space-key-share` documents (never applied by a pull).
        Invite = "invite",
        /// Shared spaces: likes and comments (`space-social`), read by the pull in their own pass.
        Social = "social",
    }
}

const SUFFIXES: &[(SyncMessageKind, &str)] = &[
    (SyncMessageKind::Batch, ".bsync"),
    (SyncMessageKind::Snapshot, ".bsnap"),
    (SyncMessageKind::Keys, ".bkeys"),
    (SyncMessageKind::Pairing, ".bpair"),
    (SyncMessageKind::Header, ""),
    (SyncMessageKind::Invite, ".binv"),
    (SyncMessageKind::Social, ".bsoc"),
];

impl SyncMessageKind {
    pub fn suffix(&self) -> &'static str {
        SUFFIXES
            .iter()
            .find(|(kind, _)| kind == self)
            .map_or("", |(_, suffix)| suffix)
    }

    pub fn from_filename(filename: &str) -> Option<Self> {
        SUFFIXES
            .iter()
            .find(|(_, suffix)| !suffix.is_empty() && filename.ends_with(suffix))
            .map(|(kind, _)| *kind)
    }

    /// Plaintext Sync messages are JSON objects with a string `bento` marker: the header or fallback pairing.
    pub fn from_text(text: &str) -> Option<Self> {
        let payload: Value = serde_json::from_str(text).ok()?;
        let marker = payload.as_object()?.get("bento")?.as_str()?;
        Some(if marker == VAULT_HEADER_MARKER || marker == SPACE_HEADER_MARKER {
            Self::Header
        } else {
            Self::Pairing
        })
    }
}

static HLC_PATTERN: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\A([0-9]{16})-([0-9]{6})-(dev_[0-9a-zA-Z_]+)\n?\z").expect("valid HLC regex"));
const MAX_COUNTER: i64 = 999_999;
/// Largest physical time the 16-digit wire format can carry; clocks saturate there instead of overflowing.
pub const MAX_HLC_PHYSICAL_MS: i64 = 10_i64.pow(16) - 1;
/// Remote clocks may run at most this far ahead of the Sync message date and of the local wall clock.
pub const MAX_CLOCK_SKEW_MS: i64 = 5 * 60 * 1000;

/// Hybrid logical clock. Ordering of the formatted string equals ordering of the tuple
/// `(physical_ms, counter, device_id)`, which is the derived `Ord`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Hlc {
    pub physical_ms: i64,
    pub counter: i64,
    pub device_id: String,
}

impl Hlc {
    pub fn new(physical_ms: i64, counter: i64, device_id: impl Into<String>) -> Result<Self, DomainError> {
        let device_id = device_id.into();
        if !(0..=MAX_HLC_PHYSICAL_MS).contains(&physical_ms) || !(0..=MAX_COUNTER).contains(&counter) {
            return Err(DomainError::validation_failed("Invalid HLC components", None));
        }
        if !device_id.starts_with("dev_") {
            return Err(DomainError::validation_failed(
                "HLC device id must start with dev_",
                None,
            ));
        }
        Ok(Self {
            physical_ms,
            counter,
            device_id,
        })
    }

    /// Components already known to be valid (derived from a valid clock).
    fn trusted(physical_ms: i64, counter: i64, device_id: &str) -> Self {
        Self {
            physical_ms,
            counter,
            device_id: device_id.to_string(),
        }
    }

    pub fn format(&self) -> String {
        format!("{:016}-{:06}-{}", self.physical_ms, self.counter, self.device_id)
    }

    pub fn parse(value: &str) -> Result<Self, DomainError> {
        let invalid = || {
            let mut details = Map::new();
            details.insert("value".into(), Value::from(value));
            DomainError::validation_failed("Invalid HLC", Some(details))
        };
        let caps = HLC_PATTERN.captures(value).ok_or_else(invalid)?;
        let physical: i64 = caps[1].parse().map_err(|_| invalid())?;
        let counter: i64 = caps[2].parse().map_err(|_| invalid())?;
        Self::new(physical, counter, &caps[3])
    }

    pub fn zero(device_id: impl Into<String>) -> Result<Self, DomainError> {
        Self::new(0, 0, device_id)
    }
}

impl fmt::Display for Hlc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format())
    }
}

/// Next local HLC after `last` given the wall clock.
pub fn hlc_tick(last: &Hlc, now_ms: i64) -> Hlc {
    let now_ms = clamp_ms(now_ms);
    if now_ms > last.physical_ms {
        return Hlc::trusted(now_ms, 0, &last.device_id);
    }
    bump(last.physical_ms, last.counter, &last.device_id)
}

/// Local HLC after observing a remote HLC; greater than both unless the format is saturated.
pub fn hlc_receive(last: &Hlc, remote: &Hlc, now_ms: i64) -> Hlc {
    let physical = last.physical_ms.max(remote.physical_ms).max(clamp_ms(now_ms));
    if physical == last.physical_ms && physical == remote.physical_ms {
        return bump(physical, last.counter.max(remote.counter), &last.device_id);
    }
    if physical == last.physical_ms {
        return bump(physical, last.counter, &last.device_id);
    }
    if physical == remote.physical_ms {
        return bump(physical, remote.counter, &last.device_id);
    }
    Hlc::trusted(physical, 0, &last.device_id)
}

fn bump(physical_ms: i64, counter: i64, device_id: &str) -> Hlc {
    if counter < MAX_COUNTER {
        return Hlc::trusted(physical_ms, counter + 1, device_id);
    }
    if physical_ms < MAX_HLC_PHYSICAL_MS {
        return Hlc::trusted(physical_ms + 1, 0, device_id);
    }
    // Saturated: only reachable from a poisoned clock, which the receive rules reject; never overflow the format.
    Hlc::trusted(MAX_HLC_PHYSICAL_MS, MAX_COUNTER, device_id)
}

fn clamp_ms(value: i64) -> i64 {
    value.clamp(0, MAX_HLC_PHYSICAL_MS)
}

/// Largest physical time accepted from a peer: the earliest of the local clock and the references, plus skew.
pub fn hlc_limit_ms(now_ms: i64, references_ms: &[Option<i64>]) -> i64 {
    references_ms
        .iter()
        .flatten()
        .fold(now_ms, |earliest, value| earliest.min(*value))
        + MAX_CLOCK_SKEW_MS
}

/// `value` is a well-formed HLC whose physical time does not exceed `limit_ms`.
pub fn hlc_within(value: &str, limit_ms: i64) -> bool {
    HLC_PATTERN
        .captures(value)
        .and_then(|caps| caps[1].parse::<i64>().ok())
        .is_some_and(|physical| physical <= limit_ms)
}

/// Unix milliseconds of a timestamp (`int(timestamp * 1000)` in float arithmetic, as earlier Bento versions computed
/// it).
pub fn datetime_ms(value: &DateTime<Utc>) -> i64 {
    let seconds = value.timestamp_micros() as f64 / 1e6;
    (seconds * 1000.0) as i64
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncOperation {
    pub op_id: String,
    pub hlc: String,
    pub device_id: String,
    pub entity: SyncEntity,
    pub entity_id: String,
    pub kind: SyncOpKind,
    pub fields: Map<String, Value>,
}

impl SyncOperation {
    pub fn new(
        op_id: impl Into<String>,
        hlc: impl Into<String>,
        device_id: impl Into<String>,
        entity: SyncEntity,
        entity_id: impl Into<String>,
        kind: SyncOpKind,
        fields: Map<String, Value>,
    ) -> Result<Self, DomainError> {
        let operation = Self {
            op_id: op_id.into(),
            hlc: hlc.into(),
            device_id: device_id.into(),
            entity,
            entity_id: entity_id.into(),
            kind,
            fields,
        };
        operation.validate()?;
        Ok(operation)
    }

    pub fn validate(&self) -> Result<(), DomainError> {
        Hlc::parse(&self.hlc)?;
        if self.entity_id.trim().is_empty() {
            return Err(DomainError::validation_failed(
                "Sync operation entity id is required",
                None,
            ));
        }
        let allowed = synced_fields(self.entity);
        let mut unknown: Vec<&String> = self
            .fields
            .keys()
            .filter(|name| !allowed.contains(&name.as_str()))
            .collect();
        if !unknown.is_empty() {
            unknown.sort();
            let mut details = Map::new();
            details.insert(
                "fields".into(),
                Value::from(unknown.into_iter().cloned().collect::<Vec<_>>()),
            );
            return Err(DomainError::validation_failed(
                "Sync operation has unsynced fields",
                Some(details),
            ));
        }
        if self.kind == SyncOpKind::Purge && !self.fields.is_empty() {
            return Err(DomainError::validation_failed("Purge operations carry no fields", None));
        }
        Ok(())
    }

    pub fn to_dict(&self) -> Map<String, Value> {
        let mut payload = Map::new();
        payload.insert("op".into(), Value::from(self.op_id.clone()));
        payload.insert("hlc".into(), Value::from(self.hlc.clone()));
        payload.insert("device".into(), Value::from(self.device_id.clone()));
        payload.insert("entity".into(), Value::from(self.entity.as_str()));
        payload.insert("id".into(), Value::from(self.entity_id.clone()));
        payload.insert("kind".into(), Value::from(self.kind.as_str()));
        payload.insert("fields".into(), Value::Object(self.fields.clone()));
        payload
    }

    /// Received ops: fields unknown to this release (added by a newer peer) are dropped, not rejected.
    pub fn from_dict(payload: &Value) -> Result<Self, DomainError> {
        let invalid = || DomainError::validation_failed("Invalid sync operation", None);
        let payload = payload.as_object().ok_or_else(invalid)?;
        let get = |key: &str| payload.get(key).ok_or_else(invalid);
        let op_id = display_str(get("op")?);
        let hlc = display_str(get("hlc")?);
        let device_id = display_str(get("device")?);
        let entity: SyncEntity = get("entity")?
            .as_str()
            .and_then(|value| value.parse().ok())
            .ok_or_else(invalid)?;
        let entity_id = display_str(get("id")?);
        let kind: SyncOpKind = get("kind")?
            .as_str()
            .and_then(|value| value.parse().ok())
            .ok_or_else(invalid)?;
        let fields = match payload.get("fields") {
            None => Map::new(),
            Some(value) if !is_truthy(value) => Map::new(),
            Some(Value::Object(map)) => known_fields(entity, map),
            Some(_) => return Err(invalid()),
        };
        Self::new(op_id, hlc, device_id, entity, entity_id, kind, fields)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncBatch {
    pub batch_id: String,
    pub device_id: String,
    pub ops: Vec<SyncOperation>,
}

impl SyncBatch {
    pub fn to_dict(&self) -> Map<String, Value> {
        let mut payload = Map::new();
        payload.insert("bento".into(), Value::from(SYNC_BATCH_MARKER));
        payload.insert("v".into(), Value::from(SYNC_PROTOCOL_VERSION));
        payload.insert("batch".into(), Value::from(self.batch_id.clone()));
        payload.insert("device".into(), Value::from(self.device_id.clone()));
        payload.insert(
            "ops".into(),
            Value::Array(self.ops.iter().map(|op| Value::Object(op.to_dict())).collect()),
        );
        payload
    }

    pub fn from_dict(payload: &Value) -> Result<Self, DomainError> {
        let invalid = || DomainError::validation_failed("Invalid sync batch", None);
        let payload = payload.as_object().ok_or_else(invalid)?;
        if payload.get("bento").and_then(Value::as_str) != Some(SYNC_BATCH_MARKER)
            || !eq_int(payload.get("v"), SYNC_PROTOCOL_VERSION)
        {
            return Err(invalid());
        }
        let batch_id = display_str(payload.get("batch").ok_or_else(invalid)?);
        let device_id = display_str(payload.get("device").ok_or_else(invalid)?);
        // `payload["ops"]` is iterated: a list yields operations; a string or object yields keys/characters,
        // each of which is an invalid operation.
        let ops = match payload.get("ops").ok_or_else(invalid)? {
            // Ops of entities a newer release added are left out, so the rest of the batch still applies.
            Value::Array(items) => items
                .iter()
                .filter(|item| !names_unknown_entity(item))
                .map(SyncOperation::from_dict)
                .collect::<Result<Vec<_>, _>>()?,
            Value::String(text) if text.is_empty() => Vec::new(),
            Value::Object(map) if map.is_empty() => Vec::new(),
            Value::String(_) | Value::Object(_) => {
                return Err(DomainError::validation_failed("Invalid sync operation", None));
            }
            _ => return Err(invalid()),
        };
        Ok(Self {
            batch_id,
            device_id,
            ops,
        })
    }
}

/// An op whose `entity` is a string this release does not know.
fn names_unknown_entity(item: &Value) -> bool {
    item.get("entity")
        .and_then(Value::as_str)
        .is_some_and(|entity| !entity.is_empty() && entity.parse::<SyncEntity>().is_err())
}

/// Last-writer-wins per field: keep only fields whose stored clock is older than the op.
pub fn fields_to_apply(op: &SyncOperation, clocks: &HashMap<String, String>) -> Map<String, Value> {
    op.fields
        .iter()
        .filter(|(name, _)| clocks.get(*name).map_or("", String::as_str) < op.hlc.as_str())
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect()
}

/// `IntegrityError` subject of an edited Sync message. Bento never edits Sync messages, so an edit (a removed
/// device can still edit channel posts, including replacing a document) makes the message invalid.
pub const SYNC_MESSAGE_EDITED: &str = "sync_message_edited";

/// Error code of a Sync document whose message was deleted (or has no document). Unlike a failed download, trying
/// again never helps, so a pull passes over it.
pub const SYNC_MESSAGE_MISSING: &str = "sync_message_missing";

pub fn sync_message_missing() -> DomainError {
    DomainError::simple(SYNC_MESSAGE_MISSING, "This Sync message no longer exists")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncMessageRef {
    pub message_id: i64,
    pub kind: SyncMessageKind,
    pub filename: String,
    pub size_bytes: i64,
    pub created_at: DateTime<Utc>,
    pub text: Option<String>,
    /// Telegram reports an edit date for this message; readers pass it over as invalid.
    pub edited: bool,
}

str_enum! {
    pub enum SyncState {
        Disabled = "disabled",
        Idle = "idle",
        Syncing = "syncing",
        Bootstrapping = "bootstrapping",
        Offline = "offline",
        Paused = "paused",
        Waiting = "waiting",
        Error = "error",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootstrapProgress {
    pub done: i64,
    pub total: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncStatus {
    pub state: SyncState,
    pub pending_ops: i64,
    pub last_push_at: Option<DateTime<Utc>>,
    pub last_pull_at: Option<DateTime<Utc>>,
    pub bootstrap: Option<BootstrapProgress>,
    pub waiting_until: Option<DateTime<Utc>>,
    pub error_code: Option<String>,
    /// Set while this device's wall clock is more than `MAX_CLOCK_SKEW_MS` off Telegram's: positive when ahead
    /// (peers drop its ops), negative when behind (it drops peers' ops), until the clock is fixed.
    pub clock_skew_ms: Option<i64>,
}

impl SyncStatus {
    pub fn new(state: SyncState) -> Self {
        Self {
            state,
            pending_ops: 0,
            last_push_at: None,
            last_pull_at: None,
            bootstrap: None,
            waiting_until: None,
            error_code: None,
            clock_skew_ms: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const HLC_A: &str = "0001730000000000-000001-dev_aa";

    fn hlc(physical_ms: i64, counter: i64, device_id: &str) -> Hlc {
        Hlc::new(physical_ms, counter, device_id).unwrap()
    }

    fn map(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap()
    }

    #[test]
    fn hlc_format_parse_round_trip_and_rejects_malformed_values() {
        let clock = hlc(1_730_000_000_123, 42, "dev_ab12");
        assert_eq!(clock.format(), "0001730000000123-000042-dev_ab12");
        assert_eq!(Hlc::parse(&clock.format()).unwrap(), clock);
        for value in [
            "",
            "1730-000042-dev_ab12",
            "0001730000000123-42-dev_ab12",
            "0001730000000123-000042-ab12",
        ] {
            assert!(Hlc::parse(value).is_err());
        }
        assert!(Hlc::new(0, 1_000_000, "dev_a").is_err());
        assert!(Hlc::new(0, 0, "device").is_err());
    }

    #[test]
    fn hlc_tick_uses_wall_clock_or_bumps_counter_and_carries_on_overflow() {
        let last = hlc(1_000, 5, "dev_a");
        assert_eq!(hlc_tick(&last, 2_000), hlc(2_000, 0, "dev_a"));
        assert_eq!(hlc_tick(&last, 1_000), hlc(1_000, 6, "dev_a"));
        assert_eq!(hlc_tick(&last, 10), hlc(1_000, 6, "dev_a"));
        assert_eq!(hlc_tick(&hlc(1_000, 999_999, "dev_a"), 500), hlc(1_001, 0, "dev_a"));
    }

    #[test]
    fn hlc_receive_is_greater_than_local_and_remote() {
        let local = hlc(1_000, 3, "dev_a");
        let cases = [
            (hlc(1_000, 9, "dev_b"), 900, hlc(1_000, 10, "dev_a")),
            (hlc(2_000, 4, "dev_b"), 1_500, hlc(2_000, 5, "dev_a")),
            (hlc(500, 4, "dev_b"), 800, hlc(1_000, 4, "dev_a")),
            (hlc(500, 4, "dev_b"), 3_000, hlc(3_000, 0, "dev_a")),
        ];
        for (remote, now_ms, expected) in cases {
            let received = hlc_receive(&local, &remote, now_ms);
            assert_eq!(received, expected);
            assert!(received.format() > local.format());
            assert!((received.physical_ms, received.counter) > (remote.physical_ms, remote.counter));
        }
    }

    #[test]
    fn hlc_string_order_equals_tuple_order_with_device_tiebreak() {
        // Deterministic pseudo-random clocks (LCG).
        let mut state: u64 = 7;
        let mut next = |bound: u64| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) % bound
        };
        let physicals = [0, 9, 10, 1_730_000_000_000];
        let devices = ["dev_a", "dev_b", "dev_z"];
        let clocks: Vec<Hlc> = (0..200)
            .map(|_| {
                let physical = physicals[next(4) as usize];
                let counter = next(1_000) as i64;
                hlc(physical, counter, devices[next(3) as usize])
            })
            .collect();
        let mut by_tuple = clocks.clone();
        by_tuple.sort();
        let mut by_string = clocks;
        by_string.sort_by_key(Hlc::format);
        assert_eq!(by_tuple, by_string);
        assert!(hlc(5, 1, "dev_a").format() < hlc(5, 1, "dev_b").format());
    }

    #[test]
    fn monotonic_sequence_of_local_and_received_clocks() {
        let mut clock = Hlc::zero("dev_a").unwrap();
        let mut observed = vec![clock.format()];
        for (step, now_ms) in [5, 5, 4, 9, 9, 9].into_iter().enumerate() {
            clock = if step % 2 == 1 {
                hlc_receive(&clock, &hlc(now_ms + 1, step as i64, "dev_b"), now_ms)
            } else {
                hlc_tick(&clock, now_ms)
            };
            observed.push(clock.format());
        }
        let mut sorted = observed.clone();
        sorted.sort();
        assert_eq!(observed, sorted);
        sorted.dedup();
        assert_eq!(sorted.len(), observed.len());
    }

    #[test]
    fn hlc_limits_and_within() {
        assert_eq!(hlc_limit_ms(10_000, &[Some(2_000)]), 2_000 + MAX_CLOCK_SKEW_MS);
        assert_eq!(hlc_limit_ms(1_000, &[Some(2_000), None]), 1_000 + MAX_CLOCK_SKEW_MS);
        let limit = hlc_limit_ms(0, &[]);
        assert!(hlc_within(&hlc(MAX_CLOCK_SKEW_MS, 0, "dev_a").format(), limit));
        assert!(!hlc_within(&hlc(MAX_CLOCK_SKEW_MS + 1, 0, "dev_a").format(), limit));
        for malformed in ["0001-000000-dev_a", "", "zzzz"] {
            assert!(!hlc_within(malformed, MAX_HLC_PHYSICAL_MS));
        }
    }

    #[test]
    fn datetime_ms_uses_float_arithmetic() {
        use chrono::TimeZone;
        let value = Utc.with_ymd_and_hms(2026, 10, 1, 12, 0, 0).unwrap() + chrono::Duration::microseconds(123_456);
        assert_eq!(datetime_ms(&value), 1_790_856_000_123);
    }

    #[test]
    fn fields_to_apply_keeps_only_strictly_newer_fields() {
        let op = SyncOperation::new(
            "op-1",
            "0001730000000005-000000-dev_b",
            "dev_b",
            SyncEntity::Asset,
            "asset_1",
            SyncOpKind::Upsert,
            map(json!({"filename": "b.jpg", "favorite": true, "folder_id": null})),
        )
        .unwrap();
        let clocks: HashMap<String, String> = [
            ("filename", "0001730000000004-000009-dev_z"),
            ("favorite", "0001730000000005-000000-dev_b"),
            ("folder_id", "0001730000000006-000000-dev_a"),
        ]
        .into_iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
        assert_eq!(fields_to_apply(&op, &clocks), map(json!({"filename": "b.jpg"})));
        assert_eq!(fields_to_apply(&op, &HashMap::new()), op.fields);
    }

    #[test]
    fn sync_operation_validation() {
        let make = |hlc: &str, entity_id: &str, kind: SyncOpKind, fields: Value| {
            SyncOperation::new("op-1", hlc, "dev_aa", SyncEntity::Folder, entity_id, kind, map(fields))
        };
        assert_eq!(
            make(HLC_A, "folder_1", SyncOpKind::Upsert, json!({"name": "Viajes"}))
                .unwrap()
                .fields
                .len(),
            1
        );
        assert!(make("not-an-hlc", "folder_1", SyncOpKind::Upsert, json!({})).is_err());
        assert!(make(HLC_A, "  ", SyncOpKind::Upsert, json!({})).is_err());
        let unsynced = make(
            HLC_A,
            "folder_1",
            SyncOpKind::Upsert,
            json!({"name": "x", "processing_state": "indexed"}),
        )
        .unwrap_err();
        assert_eq!(Value::Object(unsynced.details), json!({"fields": ["processing_state"]}));
        assert!(make(HLC_A, "folder_1", SyncOpKind::Purge, json!({"name": "x"})).is_err());
        assert_eq!(
            make(HLC_A, "folder_1", SyncOpKind::Purge, json!({})).unwrap().kind,
            SyncOpKind::Purge
        );
        assert!(
            SyncOperation::from_dict(
                &json!({"op": "x", "hlc": HLC_A, "device": "dev_aa", "entity": "nope", "id": "1", "kind": "upsert"})
            )
            .is_err()
        );
    }

    #[test]
    fn received_ops_drop_fields_from_newer_peers_while_local_ops_stay_strict() {
        let payload = json!({
            "op": "op-1",
            "hlc": HLC_A,
            "device": "dev_aa",
            "entity": "folder",
            "id": "folder_1",
            "kind": "upsert",
            "fields": {"name": "Viajes", "pin_position": 2.5, "future_field": true},
        });
        let received = SyncOperation::from_dict(&payload).unwrap();
        assert_eq!(Value::Object(received.fields.clone()), json!({"name": "Viajes"}));
        let batch = SyncBatch::from_dict(
            &json!({"bento": "sync-batch", "v": 1, "batch": "b", "device": "dev_aa", "ops": [payload]}),
        )
        .unwrap();
        assert_eq!(batch.ops, vec![received]);
        let local = SyncOperation::new(
            "op-2",
            HLC_A,
            "dev_aa",
            SyncEntity::Folder,
            "folder_1",
            SyncOpKind::Upsert,
            map(json!({"future_field": true})),
        );
        assert_eq!(local.unwrap_err().code, "validation_failed");
    }

    #[test]
    fn sync_batch_round_trips_through_json() {
        let op = SyncOperation::new(
            "op-1",
            HLC_A,
            "dev_aa",
            SyncEntity::Blob,
            "blob_1",
            SyncOpKind::Upsert,
            map(json!({"parts": [{"index": 0, "channel_id": -1001, "message_id": 7, "size_bytes": 10}], "key_epoch": 2})),
        )
        .unwrap();
        let batch = SyncBatch {
            batch_id: "batch-1".into(),
            device_id: "dev_aa".into(),
            ops: vec![op],
        };
        let encoded = serde_json::to_string(&Value::Object(batch.to_dict())).unwrap();
        let decoded: Value = serde_json::from_str(&encoded).unwrap();
        assert_eq!(SyncBatch::from_dict(&decoded).unwrap(), batch);
        assert!(
            SyncBatch::from_dict(&json!({"bento": "sync-batch", "v": 2, "batch": "b", "device": "dev_aa", "ops": []}))
                .is_err()
        );
        assert!(SyncBatch::from_dict(&json!({"bento": "sync-batch", "v": 1, "device": "dev_aa", "ops": []})).is_err());
    }

    #[test]
    fn batches_leave_out_ops_of_entities_a_newer_release_added() {
        let known = json!({"op": "op-1", "hlc": HLC_A, "device": "dev_aa", "entity": "album", "id": "album_1",
            "kind": "upsert", "fields": {"title": "Viaje"}});
        let newer = json!({"op": "op-2", "hlc": HLC_A, "device": "dev_aa", "entity": "pet", "id": "pet_1",
            "kind": "upsert", "fields": {"name": "Toby"}});
        let batch = SyncBatch::from_dict(&json!({"bento": "sync-batch", "v": 1, "batch": "b", "device": "dev_aa",
            "ops": [known, newer]}))
        .unwrap();
        assert_eq!(batch.ops.len(), 1);
        assert_eq!(batch.ops[0].entity, SyncEntity::Album);
        let malformed = json!({"op": "op-3", "hlc": HLC_A, "device": "dev_aa", "entity": 7, "id": "x",
            "kind": "upsert"});
        assert!(
            SyncBatch::from_dict(&json!({"bento": "sync-batch", "v": 1, "batch": "b", "device": "dev_aa",
                "ops": [malformed]}))
            .is_err()
        );
    }

    #[test]
    fn sync_message_kinds_from_filenames_and_text() {
        assert_eq!(
            SyncMessageKind::from_filename("1f0e.bsync"),
            Some(SyncMessageKind::Batch)
        );
        assert_eq!(
            SyncMessageKind::from_filename("x.bsnap"),
            Some(SyncMessageKind::Snapshot)
        );
        assert_eq!(SyncMessageKind::from_filename("x.bkeys"), Some(SyncMessageKind::Keys));
        assert_eq!(
            SyncMessageKind::from_filename("x.bpair"),
            Some(SyncMessageKind::Pairing)
        );
        assert_eq!(SyncMessageKind::from_filename("photo.jpg"), None);
        assert_eq!(
            SyncMessageKind::from_text(r#"{"bento": "vault-header", "v": 1}"#),
            Some(SyncMessageKind::Header)
        );
        assert_eq!(
            SyncMessageKind::from_text(r#"{"bento": "pair_request", "request_id": "r"}"#),
            Some(SyncMessageKind::Pairing)
        );
        for text in ["hola", "[1, 2]", r#"{"type": "pair_request"}"#, r#"{"bento": 1}"#] {
            assert_eq!(SyncMessageKind::from_text(text), None);
        }
        assert_eq!(SyncMessageKind::Batch.suffix(), ".bsync");
    }

    #[test]
    fn hlc_saturates_instead_of_overflowing_the_wire_format() {
        let top = hlc(MAX_HLC_PHYSICAL_MS, 999_999, "dev_a");
        for value in [
            hlc_tick(&top, 0),
            hlc_receive(&top, &top, 0),
            hlc_tick(&hlc(0, 0, "dev_a"), MAX_HLC_PHYSICAL_MS + 5),
        ] {
            assert_eq!(Hlc::parse(&value.format()).unwrap(), value);
            assert_eq!(value.format().split('-').next().unwrap().len(), 16);
        }
        assert_eq!(
            hlc_tick(&hlc(MAX_HLC_PHYSICAL_MS - 1, 999_999, "dev_a"), 0),
            hlc(MAX_HLC_PHYSICAL_MS, 0, "dev_a")
        );
        assert!(Hlc::new(MAX_HLC_PHYSICAL_MS + 1, 0, "dev_a").is_err());
    }

    #[test]
    fn remote_clock_limit_is_the_earliest_reference_plus_skew() {
        let now_ms = 1_767_268_800_000; // 2026-01-01T12:00:00Z
        let at = |offset: i64| format!("{:016}-000000-dev_peer", now_ms + offset);
        assert_eq!(hlc_limit_ms(10_000, &[Some(2_000)]), 2_000 + MAX_CLOCK_SKEW_MS);
        assert_eq!(hlc_limit_ms(1_000, &[Some(2_000), None]), 1_000 + MAX_CLOCK_SKEW_MS);
        let limit = hlc_limit_ms(now_ms, &[]);
        assert!(hlc_within(&at(MAX_CLOCK_SKEW_MS), limit));
        assert!(!hlc_within(&at(MAX_CLOCK_SKEW_MS + 1), limit));
        for malformed in ["9999999999999999-999999-dev_zzz!", "0001-000000-dev_a", "", "zzzz"] {
            assert!(!hlc_within(malformed, MAX_HLC_PHYSICAL_MS), "{malformed}");
        }
    }
}

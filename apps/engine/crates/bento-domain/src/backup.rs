use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::media_buckets::BucketKind;
use crate::spaces::PERSONAL_SPACE_ID;

crate::str_enum! {
    pub enum BackupSourceState {
        Idle = "idle",
        Scanning = "scanning",
        Uploading = "uploading",
        Paused = "paused",
        Error = "error",
    }
}

crate::str_enum! {
    pub enum BackupFileState {
        Pending = "pending",
        Uploading = "uploading",
        Done = "done",
        Skipped = "skipped",
        Failed = "failed",
        /// Phone original removed through "Liberar espacio" after its upload was verified; the asset stays.
        Freed = "freed",
    }
}

crate::str_enum! {
    pub enum BackupSourceKind {
        Folder = "folder",
        MediaStore = "media_store",
    }
}

crate::str_enum! {
    pub enum BackupSuggestionKind {
        Pictures = "pictures",
        Documents = "documents",
        Desktop = "desktop",
        Downloads = "downloads",
        MediaStore = "media_store",
    }
}

fn personal_space() -> String {
    PERSONAL_SPACE_ID.to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupSource {
    pub id: String,
    pub path: String,
    pub label: String,
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default = "default_source_state")]
    pub state: BackupSourceState,
    #[serde(default)]
    pub files_total: i64,
    #[serde(default)]
    pub files_done: i64,
    #[serde(default)]
    pub files_pending: i64,
    #[serde(default)]
    pub bytes_pending: i64,
    #[serde(default)]
    pub last_scan_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub error_code: Option<String>,
    #[serde(default = "default_source_kind")]
    pub kind: BackupSourceKind,
    #[serde(default)]
    pub bucket_id: Option<String>,
    /// Items whose capture (or added) time is older than this epoch-ms bound are skipped.
    #[serde(default)]
    pub since_ms: Option<i64>,
    #[serde(default)]
    pub bucket_kind: Option<BucketKind>,
    /// Desktop "Importar una carpeta una vez": scanned once, then the source is removed (files kept).
    #[serde(default)]
    pub one_shot: bool,
    /// Destination space of the backed-up files.
    #[serde(default = "personal_space")]
    pub space_id: String,
    /// Files whose shared space ended: the ones an explicit choice of destination would send there.
    #[serde(default)]
    pub space_ended_files: i64,
}

fn default_source_state() -> BackupSourceState {
    BackupSourceState::Idle
}

fn default_source_kind() -> BackupSourceKind {
    BackupSourceKind::Folder
}

impl BackupSource {
    /// A source with every optional field at its default.
    pub fn new(
        id: impl Into<String>,
        path: impl Into<String>,
        label: impl Into<String>,
        enabled: bool,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
    ) -> Self {
        Self {
            id: id.into(),
            path: path.into(),
            label: label.into(),
            enabled,
            created_at,
            updated_at,
            state: BackupSourceState::Idle,
            files_total: 0,
            files_done: 0,
            files_pending: 0,
            bytes_pending: 0,
            last_scan_at: None,
            error_code: None,
            kind: BackupSourceKind::Folder,
            bucket_id: None,
            since_ms: None,
            bucket_kind: None,
            one_shot: false,
            space_id: PERSONAL_SPACE_ID.to_string(),
            space_ended_files: 0,
        }
    }

    /// [`BackupFile::space_id`] of the files this source sees for the first time now.
    pub fn file_space(&self) -> Option<String> {
        (self.space_id != PERSONAL_SPACE_ID).then(|| self.space_id.clone())
    }
}

/// `error_code` of a source whose space is not on this device any more, and of the files that were only there.
pub const SPACE_ENDED: &str = "space_ended";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupFile {
    pub source_id: String,
    pub relative_path: String,
    pub size_bytes: i64,
    pub mtime_ns: i64,
    pub state: BackupFileState,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub asset_id: Option<String>,
    #[serde(default)]
    pub error_code: Option<String>,
    /// MediaStore id for `media_store` sources (`relative_path` is then the display name inside the bucket).
    #[serde(default)]
    pub source_key: Option<String>,
    /// The shared space the file goes to, or went to; `None` is the personal space. Fixed the first time the file is
    /// seen: a new destination of the source only takes files never seen before.
    #[serde(default)]
    pub space_id: Option<String>,
    /// Accepted under an earlier choice, or handed over when its space ended: the start point of the source says
    /// nothing about it.
    #[serde(default)]
    pub pinned: bool,
}

impl BackupFile {
    pub fn new(
        source_id: impl Into<String>,
        relative_path: impl Into<String>,
        size_bytes: i64,
        mtime_ns: i64,
        state: BackupFileState,
        updated_at: DateTime<Utc>,
    ) -> Self {
        Self {
            source_id: source_id.into(),
            relative_path: relative_path.into(),
            size_bytes,
            mtime_ns,
            state,
            updated_at,
            sha256: None,
            asset_id: None,
            error_code: None,
            source_key: None,
            space_id: None,
            pinned: false,
        }
    }

    pub fn destination(&self) -> &str {
        self.space_id.as_deref().unwrap_or(PERSONAL_SPACE_ID)
    }

    /// Waiting for its upload, or for a retry of it.
    pub fn is_open(&self) -> bool {
        matches!(
            self.state,
            BackupFileState::Pending | BackupFileState::Uploading | BackupFileState::Failed
        )
    }

    /// Its copy was in a space that ended and nobody has chosen another place for it.
    pub fn lost_its_space(&self) -> bool {
        self.state == BackupFileState::Skipped && self.error_code.as_deref() == Some(SPACE_ENDED)
    }

    /// The start point of the source was settled for this file: it is backed up, it was once, or it is [`Self::pinned`].
    pub fn past_start_point(&self) -> bool {
        self.pinned || self.asset_id.is_some() || self.state == BackupFileState::Done
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupSuggestion {
    pub path: String,
    pub label: String,
    pub kind: BackupSuggestionKind,
    /// MediaStore buckets (Android): bucket id and item count.
    #[serde(default)]
    pub bucket_id: Option<String>,
    #[serde(default)]
    pub count: Option<i64>,
    #[serde(default)]
    pub bucket_kind: Option<BucketKind>,
    /// Preselected: camera buckets (`RECOMMENDED_BUCKET_KINDS`) or desktop folders that look like camera rolls.
    #[serde(default)]
    pub recommended: bool,
    #[serde(default)]
    pub size_bytes: Option<i64>,
    /// The bucket was first seen after the person's last acknowledgement of the suggestions.
    #[serde(default)]
    pub is_new: bool,
}

impl BackupSuggestion {
    pub fn new(path: impl Into<String>, label: impl Into<String>, kind: BackupSuggestionKind) -> Self {
        Self {
            path: path.into(),
            label: label.into(),
            kind,
            bucket_id: None,
            count: None,
            bucket_kind: None,
            recommended: false,
            size_bytes: None,
            is_new: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaAccess {
    pub full: bool,
    pub partial: bool,
    pub location: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaBucket {
    pub bucket_id: String,
    pub name: String,
    pub relative_path: String,
    pub count: i64,
    #[serde(default)]
    pub video_count: i64,
    #[serde(default)]
    pub size_bytes: i64,
}

impl MediaBucket {
    pub fn new(
        bucket_id: impl Into<String>,
        name: impl Into<String>,
        relative_path: impl Into<String>,
        count: i64,
    ) -> Self {
        Self {
            bucket_id: bucket_id.into(),
            name: name.into(),
            relative_path: relative_path.into(),
            count,
            video_count: 0,
            size_bytes: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaItem {
    pub media_id: String,
    pub uri: String,
    pub bucket_id: String,
    pub display_name: String,
    pub mime_type: String,
    pub size_bytes: i64,
    pub generation: i64,
    #[serde(default)]
    pub date_taken_ms: Option<i64>,
    #[serde(default)]
    pub date_modified_s: Option<i64>,
    #[serde(default)]
    pub width: Option<i64>,
    #[serde(default)]
    pub height: Option<i64>,
    #[serde(default)]
    pub duration_ms: Option<i64>,
    #[serde(default)]
    pub relative_path: String,
}

impl MediaItem {
    /// Stored in `backup_files.mtime_ns`: the MediaStore generation (or modification time) changes on edit.
    pub fn change_token(&self) -> i64 {
        if self.generation > 0 {
            return self.generation;
        }
        self.date_modified_s.unwrap_or(0).saturating_mul(1_000_000_000)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupPolicy {
    #[serde(default)]
    pub paused: bool,
    #[serde(default = "yes")]
    pub pause_on_battery: bool,
    #[serde(default)]
    pub bandwidth_limit_kbps: i64,
    #[serde(default)]
    pub on_battery: bool,
    /// Auto-enable camera buckets that appear later.
    #[serde(default = "yes")]
    pub camera_auto: bool,
    #[serde(default = "yes")]
    pub include_videos: bool,
}

fn yes() -> bool {
    true
}

impl Default for BackupPolicy {
    fn default() -> Self {
        Self {
            paused: false,
            pause_on_battery: true,
            bandwidth_limit_kbps: 0,
            on_battery: false,
            camera_auto: true,
            include_videos: true,
        }
    }
}

impl BackupPolicy {
    pub fn effective_paused(&self) -> bool {
        self.paused || (self.pause_on_battery && self.on_battery)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        DateTime::<Utc>::from_timestamp(1_764_417_600, 0).unwrap()
    }

    #[test]
    fn backup_domain_defaults() {
        let source = BackupSource::new("s", "/p", "P", true, now(), now());
        assert_eq!(
            (source.since_ms, source.bucket_kind, source.one_shot),
            (None, None, false)
        );
        assert_eq!(source.space_id, PERSONAL_SPACE_ID);
        let suggestion = BackupSuggestion::new("/p", "P", BackupSuggestionKind::Pictures);
        assert_eq!(
            (
                suggestion.recommended,
                suggestion.is_new,
                suggestion.size_bytes,
                suggestion.bucket_kind
            ),
            (false, false, None, None)
        );
        assert_eq!(MediaBucket::new("b", "Camera", "DCIM/Camera/", 1).size_bytes, 0);
        let policy = BackupPolicy::default();
        assert!(policy.camera_auto && policy.include_videos);
    }

    #[test]
    fn effective_paused_follows_battery_rule() {
        let mut policy = BackupPolicy::default();
        assert!(!policy.effective_paused());
        policy.on_battery = true;
        assert!(policy.effective_paused());
        policy.pause_on_battery = false;
        assert!(!policy.effective_paused());
    }

    #[test]
    fn change_token_prefers_generation() {
        let mut item = MediaItem {
            media_id: "1".into(),
            uri: "content://x".into(),
            bucket_id: "b".into(),
            display_name: "a.jpg".into(),
            mime_type: "image/jpeg".into(),
            size_bytes: 1,
            generation: 7,
            date_taken_ms: None,
            date_modified_s: Some(3),
            width: None,
            height: None,
            duration_ms: None,
            relative_path: String::new(),
        };
        assert_eq!(item.change_token(), 7);
        item.generation = 0;
        assert_eq!(item.change_token(), 3_000_000_000);
        item.date_modified_s = None;
        assert_eq!(item.change_token(), 0);
    }
}

# Photo Backup and Gallery Contract

Contract for the photo backup and gallery designed in `design/photo-backup.md`. Names, fields and signatures here are
binding; change them in the same pull request as the code. Section numbers are referenced from code comments.

Paths: backend modules are named by crate under `apps/engine/crates` (e.g. `bento-domain/src/photo_time.rs`),
`AND` = `apps/android`, `WEB` = `apps/web/src`. Code blocks keep the original Python notation of the contract; the
Rust names mirror it (the engine kept the names of the Python backend it was ported from).

## 0. Product decisions

- **D1** One date layout `Fotos/<YYYY>/<YYYY-MM mes>` for all photo-mode media from every device. The source device is metadata shown only on demand (viewer info sheet line, Search filter "Dispositivo"). There is no per-device "Del teléfono" collection; per-folder backup status lives in Ajustes › Respaldo.
- **D2** Libraries are never reorganised or backfilled into the layout; timeline cursors are keyset only (no numeric offsets).
- **D3** Screenshots off by default; only `camera` buckets are recommended/preselected.
- **D4** A phone photo edited in place (same MediaStore id, new bytes) becomes **one** item: a new asset inherits `favorite`, albums, `folder_id`, `placement` and the capture time of the old one; the old asset goes to the Papelera (restorable for the trash retention). The viewer info sheet shows "Versión editada · la anterior está en la Papelera" while the old one is in trash. No new blob/version machinery.
- **D5** No place names; coordinates + `Abrir en Mapas` only.
- **D6** One compact Recuerdos card ("Hace N años"), minimalist, dismissible, with an off switch.

## 1. Domain (pure, `bento-domain`)

### 1.1 `bento-domain/src/photo_time.rs`

```python
class CaptureSource(StrEnum):
    USER = "user"                       # person edited the date
    EXIF_OFFSET = "exif_offset"         # DateTimeOriginal + OffsetTimeOriginal
    EXIF_MEDIASTORE = "exif_mediastore" # EXIF local time + MediaStore instant -> offset
    EXIF_GPS = "exif_gps"               # EXIF local time + GPS UTC stamp -> offset
    EXIF_ZONE = "exif_zone"             # EXIF local time interpreted in the device zone
    VIDEO_TAG = "video_tag"             # QuickTime creationdate / creation_time
    SIDECAR = "sidecar"                 # metadata file next to the media (Google Takeout photoTakenTime)
    MEDIASTORE = "mediastore"           # MediaStore DATE_TAKEN only
    FILENAME = "filename"
    FILE_MTIME = "file_mtime"
    UPLOAD = "upload"

    @property
    def estimated(self) -> bool: ...    # True for FILENAME, FILE_MTIME, UPLOAD
    @property
    def rank(self) -> int: ...          # USER=0 (best) ... UPLOAD=10, in declaration order

@dataclass(frozen=True, slots=True)
class CaptureEvidence:
    filename: str
    uploaded_at: datetime                       # aware UTC
    zone: str | None = None                     # IANA id of the uploading device ("America/Bogota")
    exif_datetime_original: str | None = None   # "YYYY:MM:DD HH:MM:SS" as stored in EXIF
    exif_offset: str | None = None              # "+05:00" / "-03:00" / "Z"
    exif_subsec: str | None = None              # "123"
    gps_datetime_utc: datetime | None = None    # from GPSDateStamp + GPSTimeStamp, aware UTC
    video_creation_utc: datetime | None = None  # aware UTC
    video_offset_min: int | None = None         # when the tag carried an offset (QuickTime creationdate)
    sidecar_taken_ms: int | None = None         # epoch ms (true instant) from a sidecar file
    mediastore_taken_ms: int | None = None      # epoch ms (true instant)
    file_mtime: datetime | None = None          # aware UTC

@dataclass(frozen=True, slots=True)
class CaptureTime:
    taken_at: datetime          # aware UTC instant
    offset_min: int | None      # local = UTC + offset; None only when no zone could be known (then local == UTC)
    taken_local: str            # naive local wall time "YYYY-MM-DDTHH:MM:SS.ffffff" (fixed width, 26 chars) — the sort key
    source: CaptureSource

    @property
    def local_date(self) -> date: ...           # date.fromisoformat(taken_local[:10])

def resolve_capture_time(evidence: CaptureEvidence) -> CaptureTime: ...
def user_capture_time(taken_local: datetime, offset_min: int | None) -> CaptureTime: ...  # source USER
def shift_capture_time(current: CaptureTime, delta: timedelta) -> CaptureTime: ...      # source USER
def parse_filename_datetime(filename: str) -> FilenameDate | None: ...
def format_taken_local(local: datetime) -> str: ...  # naive -> fixed-width string above

@dataclass(frozen=True, slots=True)
class FilenameDate:
    value: datetime        # naive local wall time, or aware UTC when is_utc
    is_utc: bool
    date_only: bool        # e.g. WhatsApp IMG-20240101-WA0003 -> 12:00 local
```

Resolution order and rules: `design/photo-backup.md` §4 table (priorities 2-11; priority 1 is `user_capture_time`). Patterns: `IMG_YYYYMMDD_HHMMSS`, `VID_YYYYMMDD_HHMMSS`, `PXL_YYYYMMDD_HHMMSSmmm` (UTC), `YYYYMMDD_HHMMSS` (Samsung), `Screenshot_YYYYMMDD-HHMMSS` and `Screenshot_YYYY-MM-DD-HH-MM-SS`, `IMG-YYYYMMDD-WAnnnn`/`VID-YYYYMMDD-WAnnnn` (date only), `signal-YYYY-MM-DD-HHMMSS`, `PANO_`/`BURST`/`MVIMG_` prefixes with the IMG layout, optional suffixes (`~2`, `(1)`, `.MP`, `_edited`). Sentinels discarded: year < 1990, `0000:00:00`, dates later than `uploaded_at + 1 day`. Offsets accepted only within ±14 h and rounded to 15 min when derived. Zone offsets are computed with `zoneinfo` at the photo's own date (DST-aware). `UPLOAD` uses `uploaded_at` and the zone's offset.

### 1.2 `bento-domain/src/media_buckets.rs`

```python
class BucketKind(StrEnum):
    CAMERA = "camera"; SCREENSHOTS = "screenshots"; SCREEN_RECORDINGS = "screen_recordings"
    MESSAGING = "messaging"; DOWNLOADS = "downloads"; APPS = "apps"; OTHER = "other"

RECOMMENDED_BUCKET_KINDS: frozenset[BucketKind] = frozenset({BucketKind.CAMERA})

def classify_bucket(relative_path: str, bucket_name: str) -> BucketKind: ...
def classify_folder_sample(camera_exif_files: int, sampled_files: int) -> bool: ...  # desktop: recommended iff sampled >= 10 and ratio >= 0.8
```

Table-driven (a module-level tuple of `(BucketKind, compiled regex on the normalised relative path)`), case-insensitive, `relative_path` like `DCIM/Camera/` (trailing slash optional). Camera: `^DCIM/(Camera|100ANDRO|100MEDIA|\d{3}[A-Z_]{5})/?$` plus `^DCIM/?$`; OEM screenshot folders under `DCIM/Screenshots` are SCREENSHOTS. Messaging: paths containing `WhatsApp`, `com.whatsapp`, `Telegram`, `org.telegram`, `Signal`, `Messenger`, `com.facebook.orca`, `Viber`. Downloads: `^Download/`. Screen recordings: `Movies/ScreenRecord`, `DCIM/ScreenRecorder`, `Movies/Screen ?recordings?`. APPS: other `^(Pictures|Movies)/.+`. Everything else OTHER.

### 1.3 `bento-domain/src/photo_layout.rs`

```python
PHOTOS_ROOT_NAME = "Fotos"
MONTH_NAMES_ES: tuple[str, ...]  # "enero" ... "diciembre"

def photo_folder_names(local_date: date) -> tuple[str, str, str]: ...  # ("Fotos", "2026", "2026-11 noviembre")
def photo_folder_ids(local_date: date) -> tuple[str, str, str]: ...    # deterministic, see below
def unique_filename(name: str, taken: Collection[str]) -> str: ...     # "a.jpg" -> "a (2).jpg" -> "a (3).jpg"; case-insensitive

class Placement(StrEnum):
    AUTO = "auto"      # placed by the layout rule; Bento may place it again (date edit)
    MANUAL = "manual"  # person chose/moved the folder; never moved by Bento
```

Deterministic folder ids so two devices creating the same month converge through sync: `"folder_" + sha256(f"bento/photo-layout/v1/{key}").hexdigest()[:32]` (same shape as `new_id("folder")`) with `key` = `root`, `YYYY`, `YYYY-MM`. The folder id prefix is `folder_`, the same prefix `new_id("folder")` produces.

### 1.4 `bento-domain/src/assets.rs`

```python
class MediaSubtype(StrEnum):
    PHOTO = "photo"; VIDEO = "video"; MOTION_PHOTO = "motion_photo"; SCREENSHOT = "screenshot"
    SCREEN_RECORDING = "screen_recording"; PANORAMA = "panorama"; BURST = "burst"

@dataclass(frozen=True, slots=True)
class AssetMetadata:
    original_filename: str
    mime_type: str
    size_bytes: int
    sha256: str
    taken_at: datetime | None = None
    exif: Mapping[str, Any] | None = None
    taken_offset_min: int | None = None
    taken_local: str | None = None          # CaptureTime.taken_local
    taken_source: CaptureSource | None = None
    width: int | None = None                # original, orientation applied
    height: int | None = None
    duration_ms: int | None = None
    gps_lat: float | None = None
    gps_lon: float | None = None
    camera_make: str | None = None
    camera_model: str | None = None
    media_subtype: MediaSubtype | None = None
    motion_video_bytes: int | None = None   # Motion Photo: length of the trailing MP4 inside the original
    thumbhash: str | None = None            # base64 (standard, no padding stripped) ThumbHash of the 256 px thumbnail

    def with_capture(self, capture: CaptureTime) -> AssetMetadata: ...

@dataclass(frozen=True, slots=True)
class Asset:
    ...
    placement: Placement = Placement.AUTO
    rotation: int = 0                       # user rotation override in degrees, one of 0/90/180/270, display-only
    replaced_by: str | None = None          # D4: set on the old asset (in trash) -> id of the edited version

    def edit_capture(self, capture: CaptureTime, at: datetime) -> Asset: ...
    def rotate(self, degrees: int, at: datetime) -> Asset: ...    # accumulates mod 360; degrees in {90, -90, 180}
    def move_to(self, folder_id: str | None, at: datetime, *, placement: Placement = Placement.MANUAL) -> Asset: ...
```

`AssetKind` stays; `media_subtype` refines it. HEIC/HEIF are `AssetKind.IMAGE`.

### 1.5 `bento-domain/src/backup.rs`

- `BackupSource` has `since_ms: int | None = None` (skip items whose capture/added time is older), `bucket_kind: BucketKind | None = None`, `one_shot: bool = False` (desktop "Importar una carpeta una vez": scanned once, then removed, files kept).
- `BackupSuggestion` has `bucket_kind: BucketKind | None`, `recommended: bool`, `size_bytes: int | None`, `is_new: bool` (bucket first seen after the last acknowledgement).
- `MediaBucket` has `size_bytes: int = 0`.
- `BackupPolicy` has `camera_auto: bool = True` (auto-enable future camera buckets), `include_videos: bool = True`.
- `MediaItem.generation` is used for the incremental diff (§3.3).

### 1.6 `bento-domain/src/asset_sources.rs`

```python
class AssetSourceKind(StrEnum):
    PHONE_FOLDER = "phone_folder"; FOLDER_BACKUP = "folder_backup"; UPLOAD = "upload"
    SHARE = "share"; TELEGRAM = "telegram"

@dataclass(frozen=True, slots=True)
class AssetSource:
    asset_id: str
    device_id: str
    kind: AssetSourceKind
    label: str | None        # bucket/folder label ("Cámara", "WhatsApp Images"), None for uploads
    bucket_kind: BucketKind | None
    added_at: datetime
```

One row per (asset, device, kind, label). Synced, so every device can show "Añadido desde <device>".

## 2. Persistence

### 2.1 Schema (migration `0011_photo_backup`, `apply_0011` in `bento-adapters/src/db/migrations.rs`)

`assets` columns: `taken_offset_min INTEGER`, `taken_local VARCHAR(26)`, `taken_source VARCHAR(24)`, `width INTEGER`, `height INTEGER`, `duration_ms INTEGER`, `gps_lat FLOAT`, `gps_lon FLOAT`, `camera_make VARCHAR(128)`, `camera_model VARCHAR(128)`, `media_subtype VARCHAR(24)`, `motion_video_bytes BIGINT`, `thumbhash VARCHAR(64)`, `placement VARCHAR(8) NOT NULL DEFAULT 'auto'`, `rotation INTEGER NOT NULL DEFAULT 0`, `replaced_by VARCHAR(64)`. Indexes: `ix_assets_timeline (mode, deleted_at, taken_local, id)`, `ix_assets_subtype (media_subtype)`.

Table `asset_sources`: `asset_id VARCHAR(64) FK assets ON DELETE CASCADE`, `device_id VARCHAR(64)`, `kind VARCHAR(24)`, `label VARCHAR(255) NOT NULL DEFAULT ''` (empty = none), `bucket_kind VARCHAR(24)`, `added_at DATETIME`; PK `(asset_id, device_id, kind, label)`; index `(device_id)`.

`backup_sources` columns: `since_ms BIGINT`, `bucket_kind VARCHAR(24)`, `one_shot BOOLEAN NOT NULL DEFAULT 0`. Table `backup_seen_buckets(bucket_id VARCHAR(64) PK, first_seen_at DATETIME, acknowledged BOOLEAN NOT NULL DEFAULT 0)`. Table `media_store_cursor(volume VARCHAR(64) PK, generation BIGINT NOT NULL, updated_at DATETIME)`. Policy flags live with the rest of the backup policy (`bento-adapters/src/backup/**` and the settings code).

### 2.2 Models, mappers, sync

- `bento-adapters/src/db/models.rs`: the columns above plus `AssetSourceModel`, `BackupSeenBucketModel`, `MediaStoreCursorModel`.
- `bento-adapters/src/repositories/mappers.rs`: `asset_from_model`/`asset_to_model` carry every field.
- `bento-adapters/src/sync/mapping.rs`: `ASSET` syncs all the asset columns above (none is device-local). `ASSET_SOURCE` TrackedModel (`SyncEntity.ASSET_SOURCE = "asset_source"` in `bento-domain/src/sync.rs`), identity fields `asset_id, device_id, kind, label`.
- `bento-adapters/src/repositories/asset_sources.rs`: `SqlAssetSourceRepository` implementing `AssetSourceRepositoryPort`.

### 2.3 Ports (`bento-ports/src/repositories.rs`)

```python
class TimelineFilter(StrEnum) lives in bento-domain/src/photos.rs (see 4.1)

class AssetRepositoryPort(Protocol):
    async def list_photos_timeline(self, *, filter: TimelineFilterSpec, cursor: str | None, limit: int
        ) -> tuple[tuple[TimelineGroup, ...], str | None]: ...
    async def photos_month_index(self, *, filter: TimelineFilterSpec) -> tuple[TimelineMonth, ...]: ...
    async def photo_ids_in_range(self, *, filter: TimelineFilterSpec, local_from: str | None, local_to: str | None,
        limit: int) -> tuple[str, ...]: ...      # taken_local in [local_from, local_to), newest first
    async def on_this_day(self, *, month_day: str, before_year: int, limit_years: int = 10
        ) -> tuple[MemoryDay, ...]: ...           # month_day "MM-DD"
    async def get_by_sha256_any(self, sha256: str) -> Asset | None: ...  # includes trashed; prefers live
    async def names_in_folder(self, folder_id: str | None) -> frozenset[str]: ...

class AssetSourceRepositoryPort(Protocol):
    async def add(self, source: AssetSource) -> None: ...                 # idempotent upsert
    async def for_asset(self, asset_id: str) -> tuple[AssetSource, ...]: ...
    async def copy(self, from_asset_id: str, to_asset_id: str) -> None: ... # D4

class TimeZonePort(Protocol):  # bento-ports/src/device.rs
    def current_zone(self) -> str | None: ...   # IANA id
```

## 3. Backend application and adapters

### 3.1 Metadata extraction (`bento-adapters/src/media/**`, `bento-application/src/ingestion/**`)

- `ExtractedUploadMetadata` (in `bento-domain/src/filenames.rs`) has `evidence: CaptureEvidence` (without `uploaded_at`/`zone`, filled by the ingestion service), `width`, `height`, `duration_ms`, `orientation`, `gps_lat`, `gps_lon`, `camera_make`, `camera_model`, `media_subtype`, `motion_video_bytes`. It has no `taken_at`: the ingestion service calls `resolve_capture_time` and stores `AssetMetadata.with_capture(...)`.
- `UploadedAssetFile` has `mediastore_taken_ms: int | None`, `file_mtime: datetime | None`, `width/height/duration_ms: int | None` (phone values win when the file has none), `source: AssetSource | None` (written after ingest), `placement: Placement | None` (`None` = decide by rule: folder given → MANUAL, photo mode without folder → AUTO layout).
- Sniffing: `ftyp` brands per `design/photo-backup.md` §4; `image/heic`, `image/heif`, `video/quicktime`.
- HEIF/HEIC decoding through libheif (`libheif-rs`, the `heif` feature of `bento-adapters`, `media/image_formats.rs`): on for desktop, CLI and Docker builds, off for Android (which decodes through the `MediaTools` bridge).
- Video: ffprobe `format.tags` `com.apple.quicktime.creationdate` (ISO with offset), `creation_time` (UTC), `stream.duration`, rotation side data, width/height. On Android, `BridgeMediaMetadataReader` provides the same through the bridge.
- Motion Photo detection from XMP (`GCamera:MotionPhoto`, `GCamera:MicroVideo` + `MicroVideoOffset`, `Container:Directory` item `Length`, Samsung `MotionPhoto_Data` marker) → `MOTION_PHOTO` + `motion_video_bytes`.
- Screenshot subtype: bucket kind SCREENSHOTS, or filename `Screenshot`/`Captura`, or PNG without camera EXIF matching a screen-size ratio.
- ThumbHash: `bento-adapters/src/media/thumbhash.rs` encoder (`rgba_to_thumbhash(w, h, rgba: &[u8]) -> Vec<u8>`, reference algorithm by Evan Wallace, MIT), run on the ≤ 100 px downscale of the 256 thumbnail right after the thumbnail is stored; saved on the asset (`thumbhash`, base64) with a manifest event. Clients implement `thumbHashToRGBA`/`thumbHashToApproximateAspectRatio` from the same reference.

### 3.2 Placement (`bento-application/src/photo_placement.rs`)

```python
class PhotoPlacementService:
    def __init__(self, *, folders: FolderRepositoryPort, assets: AssetRepositoryPort, manifest: ManifestJournalPort, clock: ClockPort): ...
    async def folder_for(self, local_date: date) -> str: ...            # ensures the 3 deterministic folders exist (create + manifest events), returns month folder id
    async def place_new(self, asset: Asset) -> Asset: ...               # AUTO photo-mode asset -> month folder + unique filename
    async def replace_after_date_edit(self, asset: Asset) -> Asset: ... # only when placement is AUTO
```

Used by: HTTP upload (no `folder_id` + photo mode), share target, phone backup, folder backup (photo mode; drive-mode files keep `Respaldo/<source>/<relative dirs>`), Telegram inbox/import media.

### 3.3 Backup (`bento-application/src/backup.rs`, `bento-adapters/src/android/media_store.rs`, `bento-adapters/src/backup/**`, `bento-http/src/routes_backup.rs`)

- Suggestions classify with `classify_bucket`; `recommended = kind in RECOMMENDED_BUCKET_KINDS`; empty buckets are kept when they are camera (count 0); `size_bytes` from the bridge; `is_new` from `backup_seen_buckets`. `POST /backup/suggestions/ack` marks all as acknowledged.
- Camera auto: on every scan, if `policy.camera_auto` and a CAMERA bucket has no source yet, create and enable it.
- No camera bucket on the device: suggestions include a `Cámara` placeholder row without `bucket_id`; enabling it sets `policy.camera_auto = true` (the source is created when the bucket appears). Removing a camera source turns `camera_auto` off. Nothing is reported as `is_new` before the first `POST /backup/suggestions/ack`.
- `since_ms`: items with `date_taken_ms` (or `date_modified_s*1000`) older than `since_ms` are recorded as SKIPPED.
- `include_videos=False`: video items recorded as SKIPPED (re-evaluated when the flag turns on).
- Incremental: the scan calls the bridge `media_changes(since_generation)` (§4.1) and stores the max generation per volume in `media_store_cursor`; a full bucket listing only on `full_reconcile` (every 12 h, after a permission change, when the cursor is missing, or when the bridge reports a volume version change).
- Single read: copy the item into staging while hashing; if the hash is known (`get_by_sha256_any`): live → link + add `AssetSource`; trashed → link only (never restore, never duplicate); else ingest from the staging file.
- D4 edits: same `source_key`, new bytes → ingest new asset, `AssetSourceRepository.copy`, copy albums, then in one transaction (`AssetRepositoryPort::replace_with_edit`) copy favorite/folder/placement/capture time from the stored old asset, set old `replaced_by`, move old to trash; the new asset's other fields stay as stored (its processing jobs may have finished meanwhile).
- Folder backup passes `file_mtime`; desktop suggestions add `recommended` via `classify_folder_sample` over ≤ 200 sampled images.
- `POST /backup/import-once {path}` → creates a `one_shot` source.
- Every `routes_backup.rs` route has a named response schema in `apps/engine/contracts/openapi.json` (so Android DTOs are generated): `BackupSourceResponse`, `BackupSourcesResponse`, `BackupSuggestionResponse`, `BackupSuggestionsResponse`, `BackupPolicyResponse`, `BackupStatusResponse`, `FreeUpSpacePreviewResponse`; request bodies `BackupSourceCreateRequest` (`kind`, `path`, `bucket_id`, `label`, `since_ms`, `one_shot`, `space_id`), `BackupSourcePatchRequest` (`enabled`, `label`, `since_ms`, `space_id`), `BackupPolicyPatchRequest` (`paused`, `pause_on_battery`, `bandwidth_limit_kbps`, `camera_auto`, `include_videos`). Field names snake_case matching the domain.

### 3.4 Timeline, selection, edits (`bento-application/src/photos.rs`, `bento-adapters/src/repositories/assets.rs`, `bento-http/src/routes_photos.rs`, `bento-domain/src/photos.rs`)

`bento-domain/src/photos.rs`:

```python
class TimelineFilter(StrEnum):
    ALL = "all"; FAVORITES = "favorites"; VIDEOS = "videos"; SCREENSHOTS = "screenshots"
    MOTION = "motion"; ALBUM = "album"; DEVICE = "device"

@dataclass(frozen=True, slots=True)
class TimelineFilterSpec:
    kind: TimelineFilter = TimelineFilter.ALL
    value: str | None = None          # album id / device id
    @staticmethod
    def parse(raw: str | None) -> TimelineFilterSpec: ...   # "all" | "favorites" | ... | "album:<id>" | "device:<id>" | "person:<id>"; invalid -> ValidationFailedError

@dataclass(frozen=True, slots=True)
class TimelineMonth: month: str; count: int; first_cursor: str     # month "YYYY-MM" (local)
@dataclass(frozen=True, slots=True)
class MemoryDay: years_ago: int; day: str; count: int; cover_asset_id: str; cursor: str
```

`TimelineGroup.day` is the local date (`taken_local[:10]`). Order `taken_local DESC, id DESC`; cursor `k.<b64 json [taken_local, id]>` only. Groups from consecutive pages may share a day; clients merge adjacent equal days.

HTTP (all under `/api`; schema names and operation ids in `apps/engine/contracts/openapi.json` fixed because Android generates DTO and method names from them):

| Method + path | Function | Request | Response |
|---|---|---|---|
| `GET /photos/timeline?cursor&limit&filter` | `photos_timeline` | — | `PhotoTimelineResponse {groups:[PhotoTimelineGroupResponse {date, assets:[AssetResponse]}], next_cursor}` |
| `GET /photos/timeline/index?filter` | `photos_timeline_index` | — | `PhotoTimelineIndexResponse {months:[PhotoTimelineMonthResponse {month, count, first_cursor}]}` |
| `POST /photos/selection` | `create_photo_selection` | `PhotoSelectionRequest {filter="all", from_local: str\|None, to_local: str\|None, asset_ids: list[str]=[]}` (`from_local` inclusive newest bound, `to_local` exclusive oldest bound, both `taken_local` strings or `YYYY-MM`/`YYYY-MM-DD` prefixes; a prefix covers the whole prefix at either end, so one month is `from_local="2026-03", to_local="2026-02"` and one day is `from_local="2026-03-10", to_local="2026-03-09"`) | `PhotoSelectionResponse {selection_id, count}` (in-memory, 10 min TTL, max 100k ids) |
| `POST /photos/bulk` | `bulk_photo_action` | `PhotoBulkRequest {selection_id: str\|None, asset_ids: list[str]=[], action: "favorite"\|"unfavorite"\|"trash"\|"add_to_album"\|"move"\|"shift_date"\|"set_date", album_id?, folder_id?, delta_minutes?: int, taken_local?: str, offset_min?: int}` | `PhotoBulkResponse {count}` |
| `PATCH /photos/{asset_id}/date` | `edit_photo_date` | `PhotoDateRequest {taken_local: str, offset_min: int\|None}` | `AssetResponse` |
| `POST /photos/{asset_id}/rotate` | `rotate_photo` | `PhotoRotateRequest {degrees: 90\|-90\|180}` | `AssetResponse` |
| `POST /photos/{asset_id}/edited-copy` | `upload_edited_copy` | multipart `file` (PNG, JPEG or WebP): the photo editor's output, saved as a new photo with the original's capture time, space and (if `manual`) folder; the original is unchanged ([photo editor](../design/photo-editor.md)) | `AssetResponse` (the copy) |
| `GET /photos/memories?today=YYYY-MM-DD` | `photo_memories` | — | `PhotoMemoriesResponse {items:[PhotoMemoryResponse {years_ago, day, count, cover_asset_id, cursor}]}` (max 1 item per past year, newest year first, count ≥ 3, max 10 years) |
| `GET /photos/cleanup?kind&limit&space` | `photo_cleanup` | `kind`: `similar`\|`screenshots`\|`large_videos` (required), `limit` assets across whole groups (default 500, 1–2000) | `PhotoCleanupResponse {kind, groups:[PhotoCleanupGroupResponse {key, assets:[AssetResponse], keep_asset_id, selected_asset_ids, total_bytes, selected_bytes}], selected_bytes, truncated, pending}`: the guided cleanup review (`design/photo-backup.md`, Limpieza); `key` is the local month (`YYYY-MM`/`unknown`) of a screenshots group, the kept photo of a similar one; `pending` counts photos not hashed yet (`similar` only) |
| `GET /assets/{asset_id}/motion` | `asset_motion_video` | Range supported | `video/mp4` bytes of the trailing MP4 (404 when not a Motion Photo) |
| `GET /assets/{asset_id}/playback` | `asset_playback` | Range supported | `video/mp4` bytes of the video's 720p playback copy, always streamed by ranges when remote (404 `playback_unavailable` without one; `architecture/video-playback-copies.md`) |
| `GET /photos/{asset_id}` | `photo_detail` | — | `AssetResponse` with `sources` filled |

`AssetResponse` photo fields: `taken_offset_min: int|None`, `taken_local: str|None`, `taken_source: str|None`, `date_estimated: bool=False`, `media_subtype: str|None`, `thumbhash: str|None`, `rotation: int=0`, `placement: str="auto"`, `replaced_by: str|None`, `motion: bool=False`, `playback_url: str|None` (`/api/assets/{id}/playback` when the video has a playback copy), `sources: list[AssetSourceResponse]=[]` (detail only), `previous_version_id: str|None` (detail only: id of a trashed asset whose `replaced_by` is this one). `AssetSourceResponse {device_id, device_name: str|None, kind, label: str|None, added_at}`. `width/height` come from the asset columns (fall back to the thumbnail); `duration_ms` from the column. `ExifSummaryResponse` unchanged.

Search: `GET /search` takes `device_id: str|None` (joins `asset_sources`); the response lists the choices as `devices: [{id, name}]` (`bento-http/src/routes_search.rs`).

Uploads: `POST /assets/upload` multipart takes optional `file_mtime_ms`, `source_kind` (`upload`|`share`); with no `folder_id` and photo mode → AUTO placement; with `folder_id` → MANUAL. Duplicate upload: live duplicate is returned as is (`X-Bento-Duplicate`), a trashed duplicate is restored and returned.

### 3.5 Device zone

`bento-adapters/src/device_zone.rs`: `SystemTimeZone` (desktop/Docker: `TZ` env, then the `/etc/localtime` symlink target under `zoneinfo`, else `None`; on Windows, `TZ`, then the zone set in the system through `iana-time-zone`). Named zones resolve through the system's time zone database; Windows has none, so its engine carries one (`jiff-tzdb`, a Windows-only dependency of `bento-domain`). Android: `BridgeTimeZone` calling `conditions` bridge method `time_zone_id()` (Kotlin returns `TimeZone.getDefault().id`). Wired in `bento-infrastructure/src/services.rs` and `bento-ffi/src`.

### 3.6 Backup into a shared space

A source has a destination, `space_id` (default `personal`), chosen folder by folder
([`shared-spaces-contract.md`](shared-spaces-contract.md)). `POST /backup/sources` and `PATCH /backup/sources/{id}` accept it;
`404 space_not_found` and `409 space_not_ready` when that space cannot take files. A `PATCH` without it changes nothing.

- **Only new files.** A shared destination without `since_ms` starts at the moment it was chosen, and the answer carries
  that `since_ms`. A one-time import (`one_shot`) is the exception: it sends what the folder has.
- **A file's destination is fixed the first time it is seen**, also when it is skipped (`backup_files.space_id`). A new
  destination is for files never seen before: what was saved stays in its space, what was waiting goes where it was going,
  and an edit goes where the file already goes. A phone item renamed in its folder is the same file. One moved to another
  phone folder, or renamed in a desktop folder, is new for the source that finds it. Going back to the personal space
  keeps `since_ms` unless the request sends another, and what had been skipped goes there if it is wanted later.
- **The start point is for files not taken yet.** A known file (`DONE`, or with an asset) whose bytes changed is backed up
  again whatever `since_ms` says. So is one accepted under an earlier choice (`backup_files.pinned`).
- **A scan never undoes a choice.** `update_source` is the only writer of the destination, the start point, the label and
  the switch; a scan writes the files it found, `last_scan_at` and the error, and only if those choices are still the
  ones it read. Otherwise it judges the same files again with the new ones.
- **Placement** is the normal one, inside the destination: dated folders for photos, the folder's tree for the rest.
- **Duplicates** are looked for only in the destination. The same photo in the personal space is not a copy for the
  others, nor the other way round. An edited photo replaces the old one only within the same space.
- **When a file is backed up.** `DONE` means that it is stored in its destination. In a shared space it is
  not a personal backup, and no screen should call it one.
- **Free up space** offers a phone original only while a live item with the same sha256, its original confirmed in the
  cloud, is in the personal space or in a shared space this device has mounted. An item in the trash or in a trashed
  folder does not count, nor one of a space that ended or whose message was deleted from the cloud, nor one that another
  member added: only their word says that the photo is there. One whose author is not known yet counts only while this
  device still has to send it. The item must also be
  the version that was backed up: its change token and size are read from the phone again, in the preview and in the
  confirmation (there, for the ones still on the phone). This holds for the personal space too.
- **The space ends.** Nothing is sent to a shared space that the person did not choose for those files. The files that were
  only there, and those waiting to go there, are handed over by themselves only when their source goes to the personal
  space by now, whatever `since_ms` says. Otherwise they stay `SKIPPED` with `space_ended`, and `space_ended_files` of the
  source counts them, until the person chooses a destination (a `PATCH` with `space_id`, also the one the source had) or
  joins the same space again. What somebody deleted in the space stays deleted.
- **A source whose own destination ended** is `paused` with `error: "space_ended"`; it never falls back to the personal
  space. While only the keys are missing the error is `space_not_ready` and it goes on by itself. It is not scanned
  again every few minutes while it waits. Any other problem of a space is an error of the sources that go there; the
  others are not affected.
- `camera_auto` and Takeout imports always use the personal space.

## 4. Android (`AND`)

### 4.1 Bridge methods (`core/engine`)

Method names are literally snake_case on the Kotlin side (the uniffi foreign traits in `bento-ffi/src/engine/bridges.rs` keep them).

- `media_store.media_changes(since_generation: Long): String` → `{"generation": Long, "volume_version": String, "items": [...MediaItem wire...], "deleted_ids": []}`. Pages hold ≤ 500 items and never split a generation (a page ends on a generation boundary). `deleted_ids` is always empty: deletions are only found on a full reconcile. A `volume_version` change ⇒ full rescan.
- `media_store.buckets()` items carry `size_bytes`.
- `conditions.time_zone_id(): String` (on the `DeviceConditions` bridge, not `media_store`) → IANA zone id (`TimeZone.getDefault().id`); the engine treats blank/invalid as `None`.

Engine adapters: `bento-adapters/src/android/media_store.rs`, `bento-adapters/src/android/bridge.rs` (`time_zone_id`), `bento-adapters/src/android/time_zone.rs`.

### 4.2 Background (`core/background`)

- `BackupWorker` early exit before starting the engine when the DataStore mirror `BackupPrefsMirror.enabled == false` or `sourceCount == 0` (mirror written by `feature/settings` on every policy/source change; class lives in `core/background`, `object BackupPrefsMirror { suspend fun write(context, enabled: Boolean, sourceCount: Int); fun read(context): Snapshot }`).
- Transfer job persisted (`setPersisted(true)`, `RECEIVE_BOOT_COMPLETED` permission) and re-armed on boot for an unfinished initial backup.
- ETA: `EtaEstimator` (pure Kotlin, `core/background`): rolling 2-minute bytes window, `fun etaSeconds(remainingBytes: Long): Long?` (null until 2 min of data); notification text `backup.eta` formatted.

### 4.3 Data (`core/data`)

```kotlin
sealed interface TimelineFilter { val wire: String
    data object All; data object Favorites; data object Videos; data object Screenshots; data object Motion
    data class Album(val id: String); data class Device(val id: String) }
TimelineRepository.positionalTimeline(filter: TimelineFilter = TimelineFilter.All, pageSize: Int = PageSizes.GRID)
TimelineRepository.monthIndex(filter: TimelineFilter = TimelineFilter.All): List<MonthIndexEntry>
TimelineRepository.select(filter: TimelineFilter, fromLocal: String?, toLocal: String?, assetIds: List<String> = emptyList()): PhotoSelectionResponse
TimelineRepository.bulk(request: PhotoBulkRequest): Undoable            // optimistic where possible
TimelineRepository.editDate(assetId: String, takenLocal: String, offsetMin: Int?): Undoable
TimelineRepository.rotate(assetId: String, degrees: Int): Undoable
TimelineRepository.memories(today: LocalDate): List<PhotoMemoryResponse>
```

Favoritos, Videos and album detail use server filters (`positionalTimeline(TimelineFilter.Album(id))`); there is no client-side scan. `Invalidations` coalesces timeline invalidations to ≤ 1 per 2 s and refetches the month index only when the counts change. `UploadCoordinator` lives in `core/data/upload/` so Fotos and Archivos share it. Grouping and "Hoy/Ayer" use `taken_local` and the device's current zone (no UTC).

### 4.4 Design system (`core/designsystem`)

`ThumbHash.kt`: `object ThumbHash { fun toBitmap(hash: ByteArray): ImageBitmap; fun aspectRatio(hash: ByteArray): Float }`; `MediaTile`/`BentoMediaImage` take `thumbhash: String?` rendered under the thumbnail (no fade from grey).

### 4.5 Features

- `feature/settings` + `feature/onboarding`: "Elige qué respaldar" (`design/photo-backup.md` §1) for setup and Ajustes; `since`, new-folders row, include videos, summary line, per-folder status list.
- `feature/photos`: filters, year view (pinch level after Month: `Density.Year`), Recuerdos card, select day/month/all via selection tokens, thumbhash tiles, photo-picker upload via `UploadCoordinator`, `rotation` applied to tiles.
- `feature/viewer`: info sheet date with zone + "Fecha estimada · Editar", "Añadido desde", "Versión editada…", Editar fecha y hora (single + bulk from photos), rotate, Motion Photo (long-press plays `/assets/{id}/motion`, `Movimiento` toggle), rotation applied.
- `feature/collections`: Favoritos/Videos/album detail via filters.
- `feature/search`: "Dispositivo" filter chip.

Strings: each feature owns `core/strings/src/main/res/values{,-en}/strings_<feature>.xml`; keys from the Spanish copy section of `design/photo-backup.md`, snake_case (`backup_choose_title`).

## 5. Web (`WEB`)

- `api/photos.ts`: types mirroring §3.4 (`TimelineFilter` string union, `PhotoSelection`, `PhotoBulkRequest`, `PhotoMemory`, extended `Asset`), functions `getTimeline({cursor, limit, filter})`, `getTimelineIndex(filter)`, `createSelection`, `bulkAction`, `editDate`, `rotate`, `getMemories(today)`, `motionVideoUrl(id)`.
- `lib/thumbhash.ts`: `thumbHashToDataURL(hash: Uint8Array): string`, `thumbHashToApproximateAspectRatio`.
- `features/photos/**`: infinite timeline via an in-house cursor hook + an in-house row virtualiser (TanStack Query/Virtual are not dependencies of `apps/web`; do not add them) (rows of tiles + header rows), month scrubber from the index, sticky headers, Shift-range selection, keyboard nav, filter chips, Recuerdos card, drag-and-drop upload + progress tray, lightbox with arrow paging, info panel (date+zone, estimated, added from, edit date, rotate, motion play).
- `features/settings/BackupSection.tsx` + `api/backup.ts`: recommended badge, `Importar una carpeta una vez`.
- i18n: keys from the Spanish copy section of `design/photo-backup.md` (camelCase) in `WEB/i18n/**`.

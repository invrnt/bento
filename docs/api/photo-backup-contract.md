# Photo Backup and Gallery — Implementation Contract

Binding for the implementation of `design/photo-backup.md`. Names, fields and signatures here are fixed; a needed change is recorded in the pull request for maintainer review instead of improvised. No backward compatibility is kept anywhere (no users yet): rename, drop and reshape freely within the touched modules, and never add legacy fallbacks.

Paths: `PY` = `apps/api/src/bento`, `TESTS` = `apps/api/tests`, `AND` = `apps/android`, `WEB` = `apps/web/src`.

## 0. Owner decisions (2026-11-29)

- **D1** One date layout `Fotos/<YYYY>/<YYYY-MM mes>` for all photo-mode media from every device. The source device is metadata shown only on demand (viewer info sheet line, Search filter "Dispositivo"). Colecciones › "Del teléfono" is removed; per-folder backup status lives in Ajustes › Respaldo.
- **D2** No migration, backfill or reorganisation of existing libraries; no legacy cursor/offset support.
- **D3** Screenshots off by default; only `camera` buckets are recommended/preselected.
- **D4** A phone photo edited in place (same MediaStore id, new bytes) becomes **one** item: a new asset inherits `favorite`, albums, `folder_id`, `placement` and the capture time of the old one; the old asset goes to the Papelera (restorable for the trash retention). The viewer info sheet shows "Versión editada · la anterior está en la Papelera" while the old one is in trash. No new blob/version machinery.
- **D5** No place names; coordinates + `Abrir en Mapas` only.
- **D6** One compact Recuerdos card ("Hace N años"), minimalist, dismissible, with an off switch.

## 1. Domain (pure, `PY/domain`)

### 1.1 `domain/photo_time.py` (new)

```python
class CaptureSource(StrEnum):
    USER = "user"                       # person edited the date
    EXIF_OFFSET = "exif_offset"         # DateTimeOriginal + OffsetTimeOriginal
    EXIF_MEDIASTORE = "exif_mediastore" # EXIF local time + MediaStore instant -> offset
    EXIF_GPS = "exif_gps"               # EXIF local time + GPS UTC stamp -> offset
    EXIF_ZONE = "exif_zone"             # EXIF local time interpreted in the device zone
    VIDEO_TAG = "video_tag"             # QuickTime creationdate / creation_time
    MEDIASTORE = "mediastore"           # MediaStore DATE_TAKEN only
    FILENAME = "filename"
    FILE_MTIME = "file_mtime"
    UPLOAD = "upload"

    @property
    def estimated(self) -> bool: ...    # True for FILENAME, FILE_MTIME, UPLOAD
    @property
    def rank(self) -> int: ...          # USER=0 (best) ... UPLOAD=9, in declaration order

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

Resolution order and rules: `design/photo-backup.md` §4 table (priorities 2-10; priority 1 is `user_capture_time`). Patterns: `IMG_YYYYMMDD_HHMMSS`, `VID_YYYYMMDD_HHMMSS`, `PXL_YYYYMMDD_HHMMSSmmm` (UTC), `YYYYMMDD_HHMMSS` (Samsung), `Screenshot_YYYYMMDD-HHMMSS` and `Screenshot_YYYY-MM-DD-HH-MM-SS`, `IMG-YYYYMMDD-WAnnnn`/`VID-YYYYMMDD-WAnnnn` (date only), `signal-YYYY-MM-DD-HHMMSS`, `PANO_`/`BURST`/`MVIMG_` prefixes with the IMG layout, optional suffixes (`~2`, `(1)`, `.MP`, `_edited`). Sentinels discarded: year < 1990, `0000:00:00`, dates later than `uploaded_at + 1 day`. Offsets accepted only within ±14 h and rounded to 15 min when derived. Zone offsets are computed with `zoneinfo` at the photo's own date (DST-aware). `UPLOAD` uses `uploaded_at` and the zone's offset.

### 1.2 `domain/media_buckets.py` (new)

```python
class BucketKind(StrEnum):
    CAMERA = "camera"; SCREENSHOTS = "screenshots"; SCREEN_RECORDINGS = "screen_recordings"
    MESSAGING = "messaging"; DOWNLOADS = "downloads"; APPS = "apps"; OTHER = "other"

RECOMMENDED_BUCKET_KINDS: frozenset[BucketKind] = frozenset({BucketKind.CAMERA})

def classify_bucket(relative_path: str, bucket_name: str) -> BucketKind: ...
def classify_folder_sample(camera_exif_files: int, sampled_files: int) -> bool: ...  # desktop: recommended iff sampled >= 10 and ratio >= 0.8
```

Table-driven (a module-level tuple of `(BucketKind, compiled regex on the normalised relative path)`), case-insensitive, `relative_path` like `DCIM/Camera/` (trailing slash optional). Camera: `^DCIM/(Camera|100ANDRO|100MEDIA|\d{3}[A-Z_]{5})/?$` plus `^DCIM/?$`; OEM screenshot folders under `DCIM/Screenshots` are SCREENSHOTS. Messaging: paths containing `WhatsApp`, `com.whatsapp`, `Telegram`, `org.telegram`, `Signal`, `Messenger`, `com.facebook.orca`, `Viber`. Downloads: `^Download/`. Screen recordings: `Movies/ScreenRecord`, `DCIM/ScreenRecorder`, `Movies/Screen ?recordings?`. APPS: other `^(Pictures|Movies)/.+`. Everything else OTHER.

### 1.3 `domain/photo_layout.py` (new)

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

### 1.4 `domain/assets.py` (edit)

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
    # new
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
    ... existing fields ...
    placement: Placement = Placement.AUTO
    rotation: int = 0                       # user rotation override in degrees, one of 0/90/180/270, display-only
    replaced_by: str | None = None          # D4: set on the old asset (in trash) -> id of the edited version

    def edit_capture(self, capture: CaptureTime, at: datetime) -> Asset: ...
    def rotate(self, degrees: int, at: datetime) -> Asset: ...    # accumulates mod 360; degrees in {90, -90, 180}
    def move_to(self, folder_id: str | None, at: datetime, *, placement: Placement = Placement.MANUAL) -> Asset: ...
```

`AssetKind` stays; `media_subtype` refines it. HEIC/HEIF are `AssetKind.IMAGE`.

### 1.5 `domain/backup.py` (edit)

- `BackupSource` gains `since_ms: int | None = None` (skip items whose capture/added time is older), `bucket_kind: BucketKind | None = None`, `one_shot: bool = False` (desktop "Importar una carpeta una vez": scanned once, then removed, files kept).
- `BackupSuggestion` gains `bucket_kind: BucketKind | None`, `recommended: bool` (replaces `suggested`, remove `suggested`), `size_bytes: int | None`, `is_new: bool` (bucket first seen after the last acknowledgement).
- `MediaBucket` gains `size_bytes: int = 0`.
- `BackupPolicy` gains `camera_auto: bool = True` (auto-enable future camera buckets), `include_videos: bool = True`.
- `MediaItem.generation` is used for the incremental diff (§3.3).

### 1.6 `domain/asset_sources.py` (new)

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

### 2.1 Migration `apps/api/migrations/versions/0011_photo_backup.py`

`assets` add: `taken_offset_min INTEGER`, `taken_local VARCHAR(26)`, `taken_source VARCHAR(24)`, `width INTEGER`, `height INTEGER`, `duration_ms INTEGER`, `gps_lat FLOAT`, `gps_lon FLOAT`, `camera_make VARCHAR(128)`, `camera_model VARCHAR(128)`, `media_subtype VARCHAR(24)`, `motion_video_bytes BIGINT`, `thumbhash VARCHAR(64)`, `placement VARCHAR(8) NOT NULL DEFAULT 'auto'`, `rotation INTEGER NOT NULL DEFAULT 0`, `replaced_by VARCHAR(64)`. Indexes: drop `ix_assets_taken_at`; add `ix_assets_timeline (mode, deleted_at, taken_local, id)`, `ix_assets_subtype (media_subtype)`.

New table `asset_sources`: `asset_id VARCHAR(64) FK assets ON DELETE CASCADE`, `device_id VARCHAR(64)`, `kind VARCHAR(24)`, `label VARCHAR(255) NOT NULL DEFAULT ''` (empty = none), `bucket_kind VARCHAR(24)`, `added_at DATETIME`; PK `(asset_id, device_id, kind, label)`; index `(device_id)`.

`backup_sources` add: `since_ms BIGINT`, `bucket_kind VARCHAR(24)`, `one_shot BOOLEAN NOT NULL DEFAULT 0`. New table `backup_seen_buckets(bucket_id VARCHAR(64) PK, first_seen_at DATETIME, acknowledged BOOLEAN NOT NULL DEFAULT 0)`. New table `media_store_cursor(volume VARCHAR(64) PK, generation BIGINT NOT NULL, updated_at DATETIME)`. Policy flags live where the existing backup policy is stored (see `adapters/backup/**` and the settings code).

### 2.2 Models, mappers, sync

- `infrastructure/db/models.py`: columns above + `AssetSourceModel`, `BackupSeenBucketModel`, `MediaStoreCursorModel`.
- `adapters/repositories/mappers.py`: `asset_from_model`/`asset_to_model` carry every new field.
- `adapters/sync/mapping.py`: `ASSET` tracks every new asset column except none are device-local (all synced); `datetimes` unchanged. New `ASSET_SOURCE` TrackedModel (`SyncEntity.ASSET_SOURCE = "asset_source"` added to `domain/sync.py`), identity fields `asset_id, device_id, kind, label`.
- `adapters/repositories/asset_sources.py` (new): `SqlAssetSourceRepository` implementing `AssetSourceRepositoryPort`.

### 2.3 Ports (`PY/ports/repositories.py` edits)

```python
class TimelineFilter(StrEnum) lives in domain/photos.py (see 4.1)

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

class TimeZonePort(Protocol):  # PY/ports/device.py
    def current_zone(self) -> str | None: ...   # IANA id
```

## 3. Backend application and adapters

### 3.1 Metadata extraction (`PY/adapters/media/**`, `PY/application/ingestion/**`)

- `ExtractedUploadMetadata` (in `application/ingestion/metadata.py`) gains: `evidence: CaptureEvidence` (without `uploaded_at`/`zone`, filled by the ingestion service), `width`, `height`, `duration_ms`, `orientation`, `gps_lat`, `gps_lon`, `camera_make`, `camera_model`, `media_subtype`, `motion_video_bytes`. `taken_at` is removed from it; the ingestion service calls `resolve_capture_time` and stores `AssetMetadata.with_capture(...)`.
- `UploadedAssetFile` gains `mediastore_taken_ms: int | None`, `file_mtime: datetime | None`, `width/height/duration_ms: int | None` (phone values win when the file has none), `source: AssetSource | None` (written after ingest), `placement: Placement | None` (`None` = decide by rule: folder given → MANUAL, photo mode without folder → AUTO layout). Remove `taken_at`.
- Sniffing: `ftyp` brands per `design/photo-backup.md` §4; `image/heic`, `image/heif`, `video/quicktime`.
- `pillow-heif` registered once (`register_heif_opener()`) when importable; added to the `desktop` and `docker` extras (not `android`).
- Video: ffprobe `format.tags` `com.apple.quicktime.creationdate` (ISO with offset), `creation_time` (UTC), `stream.duration`, rotation side data, width/height. On Android, `BridgeMediaMetadataReader` provides the same through the existing bridge.
- Motion Photo detection from XMP (`GCamera:MotionPhoto`, `GCamera:MicroVideo` + `MicroVideoOffset`, `Container:Directory` item `Length`, Samsung `MotionPhoto_Data` marker) → `MOTION_PHOTO` + `motion_video_bytes`.
- Screenshot subtype: bucket kind SCREENSHOTS, or filename `Screenshot`/`Captura`, or PNG without camera EXIF matching a screen-size ratio.
- ThumbHash: `adapters/media/thumbhash.py` pure-Python encoder (`rgba_to_thumbhash(w, h, rgba: bytes) -> bytes`, reference algorithm by Evan Wallace, MIT), run on the ≤ 100 px downscale of the 256 thumbnail right after the thumbnail is stored; saved on the asset (`thumbhash`, base64) with a manifest event. Clients implement `thumbHashToRGBA`/`thumbHashToApproximateAspectRatio` from the same reference.

### 3.2 Placement (`PY/application/photo_placement.py`, new)

```python
class PhotoPlacementService:
    def __init__(self, *, folders: FolderRepositoryPort, assets: AssetRepositoryPort, manifest: ManifestJournalPort, clock: ClockPort): ...
    async def folder_for(self, local_date: date) -> str: ...            # ensures the 3 deterministic folders exist (create + manifest events), returns month folder id
    async def place_new(self, asset: Asset) -> Asset: ...               # AUTO photo-mode asset -> month folder + unique filename
    async def replace_after_date_edit(self, asset: Asset) -> Asset: ... # only when placement is AUTO
```

Used by: HTTP upload (no `folder_id` + photo mode), share target, phone backup, folder backup (photo mode; drive-mode files keep `Respaldo/<source>/<relative dirs>`), Telegram inbox/import media. `Del teléfono/...` is deleted from the code.

### 3.3 Backup (`PY/application/backup.py`, `PY/adapters/android/media_store.py`, `PY/adapters/backup/**`, `PY/interfaces/http/routes_backup.py`)

- Suggestions classify with `classify_bucket`; `recommended = kind in RECOMMENDED_BUCKET_KINDS`; empty buckets are kept when they are camera (count 0); `size_bytes` from the bridge; `is_new` from `backup_seen_buckets`. `POST /backup/suggestions/ack` marks all as acknowledged.
- Camera auto: on every scan, if `policy.camera_auto` and a CAMERA bucket has no source yet, create and enable it.
- No camera bucket on the device: suggestions include a `Cámara` placeholder row without `bucket_id`; enabling it sets `policy.camera_auto = true` (the source is created when the bucket appears). Removing a camera source turns `camera_auto` off. Nothing is reported as `is_new` before the first `POST /backup/suggestions/ack`.
- `since_ms`: items with `date_taken_ms` (or `date_modified_s*1000`) older than `since_ms` are recorded as SKIPPED.
- `include_videos=False`: video items recorded as SKIPPED (re-evaluated when the flag turns on).
- Incremental: the scan calls the bridge `media_changes(since_generation)` (§4.1) and stores the max generation per volume in `media_store_cursor`; a full bucket listing only on `full_reconcile` (every 12 h, after a permission change, when the cursor is missing, or when the bridge reports a volume version change).
- Single read: copy the item into staging while hashing; if the hash is known (`get_by_sha256_any`): live → link + add `AssetSource`; trashed → link only (never restore, never duplicate); else ingest from the staging file.
- D4 edits: same `source_key`, new bytes → ingest new asset, `AssetSourceRepository.copy`, copy favorite/albums/folder/placement/capture time, set old `replaced_by`, move old to trash.
- Folder backup passes `file_mtime`; desktop suggestions add `recommended` via `classify_folder_sample` over ≤ 200 sampled images.
- `POST /backup/import-once {path}` → creates a `one_shot` source.
- Every `routes_backup.py` route declares a Pydantic `response_model` (so Android DTOs are generated): `BackupSourceResponse`, `BackupSourcesResponse`, `BackupSuggestionResponse`, `BackupSuggestionsResponse`, `BackupPolicyResponse`, `BackupStatusResponse`, `FreeUpSpacePreviewResponse`; request bodies `BackupSourceCreateRequest` (gains `since_ms`, `one_shot`), `BackupSourcePatchRequest` (`enabled`, `since_ms`), `BackupPolicyPatchRequest` (gains `camera_auto`, `include_videos`). Field names snake_case matching the domain.

### 3.4 Timeline, selection, edits (`PY/application/photos.py`, `PY/adapters/repositories/assets.py`, `PY/interfaces/http/routes.py` photo section, `PY/domain/photos.py`)

`domain/photos.py` gains:

```python
class TimelineFilter(StrEnum):
    ALL = "all"; FAVORITES = "favorites"; VIDEOS = "videos"; SCREENSHOTS = "screenshots"
    MOTION = "motion"; ALBUM = "album"; DEVICE = "device"

@dataclass(frozen=True, slots=True)
class TimelineFilterSpec:
    kind: TimelineFilter = TimelineFilter.ALL
    value: str | None = None          # album id / device id
    @staticmethod
    def parse(raw: str | None) -> TimelineFilterSpec: ...   # "all" | "favorites" | ... | "album:<id>" | "device:<id>"; invalid -> ValidationFailedError

@dataclass(frozen=True, slots=True)
class TimelineMonth: month: str; count: int; first_cursor: str     # month "YYYY-MM" (local)
@dataclass(frozen=True, slots=True)
class MemoryDay: years_ago: int; day: str; count: int; cover_asset_id: str; cursor: str
```

`TimelineGroup.day` becomes the local date (`taken_local[:10]`). Order `taken_local DESC, id DESC`; cursor `k.<b64 json [taken_local, id]>` only. Groups from consecutive pages may share a day; clients merge adjacent equal days (already the Android behaviour).

HTTP (all under `/api`, Pydantic names fixed; FastAPI function names fixed because Android generates method names from them):

| Method + path | Function | Request | Response |
|---|---|---|---|
| `GET /photos/timeline?cursor&limit&filter` | `photos_timeline` | — | `PhotoTimelineResponse {groups:[PhotoTimelineGroupResponse {date, assets:[AssetResponse]}], next_cursor}` |
| `GET /photos/timeline/index?filter` | `photos_timeline_index` | — | `PhotoTimelineIndexResponse {months:[PhotoTimelineMonthResponse {month, count, first_cursor}]}` |
| `POST /photos/selection` | `create_photo_selection` | `PhotoSelectionRequest {filter="all", from_local: str\|None, to_local: str\|None, asset_ids: list[str]=[]}` (`from_local` inclusive newest bound, `to_local` exclusive oldest bound, both `taken_local` strings or `YYYY-MM`/`YYYY-MM-DD` prefixes; a prefix covers the whole prefix at either end, so one month is `from_local="2026-03", to_local="2026-02"` and one day is `from_local="2026-03-10", to_local="2026-03-09"`) | `PhotoSelectionResponse {selection_id, count}` (in-memory, 10 min TTL, max 100k ids) |
| `POST /photos/bulk` | `bulk_photo_action` | `PhotoBulkRequest {selection_id: str\|None, asset_ids: list[str]=[], action: "favorite"\|"unfavorite"\|"trash"\|"add_to_album"\|"move"\|"shift_date"\|"set_date", album_id?, folder_id?, delta_minutes?: int, taken_local?: str, offset_min?: int}` | `PhotoBulkResponse {count}` |
| `PATCH /photos/{asset_id}/date` | `edit_photo_date` | `PhotoDateRequest {taken_local: str, offset_min: int\|None}` | `AssetResponse` |
| `POST /photos/{asset_id}/rotate` | `rotate_photo` | `PhotoRotateRequest {degrees: 90\|-90\|180}` | `AssetResponse` |
| `GET /photos/memories?today=YYYY-MM-DD` | `photo_memories` | — | `PhotoMemoriesResponse {items:[PhotoMemoryResponse {years_ago, day, count, cover_asset_id, cursor}]}` (max 1 item per past year, newest year first, count ≥ 3, max 10 years) |
| `GET /assets/{asset_id}/motion` | `asset_motion_video` | Range supported | `video/mp4` bytes of the trailing MP4 (404 when not a Motion Photo) |
| `GET /photos/{asset_id}` | `photo_detail` | — | `AssetResponse` with `sources` filled |

`AssetResponse` gains: `taken_offset_min: int|None`, `taken_local: str|None`, `taken_source: str|None`, `date_estimated: bool=False`, `media_subtype: str|None`, `thumbhash: str|None`, `rotation: int=0`, `placement: str="auto"`, `replaced_by: str|None`, `motion: bool=False`, `sources: list[AssetSourceResponse]=[]` (detail only), `previous_version_id: str|None` (detail only: id of a trashed asset whose `replaced_by` is this one). `AssetSourceResponse {device_id, device_name: str|None, kind, label: str|None, added_at}`. `width/height` come from the asset columns (fall back to the thumbnail); `duration_ms` from the column. `ExifSummaryResponse` unchanged.

Search: `GET /search` gains `device_id: str|None` (joins `asset_sources`), exposed in search filter facets as `devices:[{id, name}]` if facets exist (see `routes_search.py`).

Uploads: `POST /assets/upload` multipart gains optional `file_mtime_ms`, `source_kind` (`upload`|`share`); with no `folder_id` and photo mode → AUTO placement; with `folder_id` → MANUAL. Duplicate upload: live duplicate is returned as is (`X-Bento-Duplicate`), a trashed duplicate is restored and returned.

### 3.5 Device zone

`PY/adapters/device_zone.py`: `SystemTimeZone` (desktop/Docker: `TZ` env, then `/etc/localtime` symlink target under `zoneinfo`, then Windows via `tzlocal`-free registry read is out of scope → `None`). Android: `BridgeTimeZone` calling `conditions` bridge method `time_zone_id()` (Kotlin returns `TimeZone.getDefault().id`). Wired in `infrastructure/services.py` and `interfaces/android/**`.

## 4. Android (`AND`)

### 4.1 Bridge additions (`core/engine`)

Method names are literally snake_case on the Kotlin side (Chaquopy calls them by name).

- `media_store.media_changes(since_generation: Long): String` → `{"generation": Long, "volume_version": String, "items": [...MediaItem wire...], "deleted_ids": []}`. Pages hold ≤ 500 items and never split a generation (a page ends on a generation boundary). `deleted_ids` is always empty: deletions are only found on a full reconcile. A `volume_version` change ⇒ full rescan.
- `media_store.buckets()` items gain `size_bytes`.
- `conditions.time_zone_id(): String` (on the `DeviceConditions` bridge, not `media_store`) → IANA zone id (`TimeZone.getDefault().id`); Python treats blank/invalid as `None`.

Python adapters: `adapters/android/media_store.py`, `adapters/android/bridge.py` (`time_zone_id`), `adapters/android/time_zone.py`.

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

`filteredTimeline` and the client-side Favoritos/Videos scan are deleted; album detail uses `positionalTimeline(TimelineFilter.Album(id))`. `Invalidations` coalesces timeline invalidations to ≤ 1 per 2 s and refetches the month index only when the counts change. `UploadCoordinator` moves from `feature/files` to `core/data/upload/` (same API) so Fotos and Archivos share it. Grouping and "Hoy/Ayer" use `taken_local` and the device's current zone (no UTC).

### 4.4 Design system (`core/designsystem`)

`ThumbHash.kt`: `object ThumbHash { fun toBitmap(hash: ByteArray): ImageBitmap; fun aspectRatio(hash: ByteArray): Float }`; `MediaTile`/`BentoMediaImage` gain `thumbhash: String?` rendered under the thumbnail (no fade from grey).

### 4.5 Features

- `feature/settings` + `feature/onboarding`: "Elige qué respaldar" (`design/photo-backup.md` §1) for setup and Ajustes; `since`, new-folders row, include videos, summary line, per-folder status list (replaces Colecciones › Del teléfono).
- `feature/photos`: filters, year view (pinch level after Month: `Density.Year`), Recuerdos card, select day/month/all via selection tokens, thumbhash tiles, photo-picker upload via `UploadCoordinator`, `rotation` applied to tiles.
- `feature/viewer`: info sheet date with zone + "Fecha estimada · Editar", "Añadido desde", "Versión editada…", Editar fecha y hora (single + bulk from photos), rotate, Motion Photo (long-press plays `/assets/{id}/motion`, `Movimiento` toggle), rotation applied.
- `feature/collections`: remove Del teléfono; Favoritos/Videos/album detail via filters.
- `feature/search`: "Dispositivo" filter chip.

Strings: each feature owns `core/strings/src/main/res/values{,-en}/strings_<feature>.xml`; keys from the Spanish copy section of `design/photo-backup.md`, snake_case (`backup_choose_title`).

## 5. Web (`WEB`)

- `api/photos.ts`: types mirroring §3.4 exactly (`TimelineFilter` string union, `PhotoSelection`, `PhotoBulkRequest`, `PhotoMemory`, extended `Asset`), functions `getTimeline({cursor, limit, filter})`, `getTimelineIndex(filter)`, `createSelection`, `bulkAction`, `editDate`, `rotate`, `getMemories(today)`, `motionVideoUrl(id)`.
- `lib/thumbhash.ts`: `thumbHashToDataURL(hash: Uint8Array): string`, `thumbHashToApproximateAspectRatio`.
- `features/photos/**`: infinite timeline via an in-house cursor hook + an in-house row virtualiser (TanStack Query/Virtual are not dependencies of `apps/web`; do not add them) (rows of tiles + header rows), month scrubber from the index, sticky headers, Shift-range selection, keyboard nav, filter chips, Recuerdos card, drag-and-drop upload + progress tray, lightbox with arrow paging, info panel (date+zone, estimated, added from, edit date, rotate, motion play).
- `features/settings/BackupSection.tsx` + `api/backup.ts`: recommended badge, `Importar una carpeta una vez`.
- i18n: one owner maintains the dictionaries (`WEB/i18n/**`); other web changes use keys from the Spanish copy section of `design/photo-backup.md` (camelCase as listed) plus keys they list in the pull request.

## 6. Testing rules

Write tests next to the code they cover. Heavy commands (full pytest, Gradle, tsc/vite/vitest) run in scoped batches: `uv run --project apps/api pytest -q -x` for the affected paths; `bun`/`npm` scripts already in `apps/web/package.json`; Gradle `check` at most 2 at a time. A single pure-Python test file (`uv run --project apps/api pytest -q TESTS/unit/photos/test_x.py`) may run on its own when it needs no services.

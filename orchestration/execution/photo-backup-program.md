# Photo Backup and Gallery Program (Stages 27-30)

Goal: phone and computer photo backup that a non-technical person trusts on day one, and a gallery that holds its own next to the phone's stock gallery and Google Photos (editing tools aside). Concretely:

1. **Automatic backup** of the folders the person chooses. Camera folders are recommended and preselected. Everything else (WhatsApp, Telegram, memes, downloads, screenshots) is visible but opt-in, so junk is never uploaded by default.
2. **Manual upload** from every surface (Fotos, Archivos, share sheet, web/desktop drag and drop), with the same background reliability as automatic backup.
3. **Correct metadata**: the original bytes are stored untouched (EXIF, GPS, Motion Photo payloads), and Bento's index has the right capture moment, the right local day, dimensions, duration and type for every photo and video.
4. **Tidy organisation**: backed-up media lands in one predictable folder layout in Archivos, the same on every device and backup source.
5. **Gallery excellence**: newest-first timeline grouped by the day the person lived, instant scrolling through 100k items, and the everyday gestures and views people expect from a modern gallery, on Android first, then web/desktop.

Implementation contract (names, fields, signatures, routes): `api/photo-backup-contract.md`. Binding docs this program amends: `product/android.md` §3, §4.3, §4.4, §4.7, §4.8, §5, `product/photos.md`, `product/upload.md`, `api/android-endpoints.md` §3/§5, `api/asset-upload-contract.md`, `architecture/telegram-first.md` (manifest fields), `testing/android-journeys.md`. There are no users yet: no backward compatibility, migration of existing libraries or legacy fallbacks anywhere.

## Where the code stands (audit of `c34f655b`, 2026-11-29)

Most of the plumbing exists. This program is about correctness, organisation and polish, not a rewrite.

**Already built and good:** MediaStore buckets as `BackupSource(kind=media_store)` with `BackupFile` idempotency rows (`application/backup.py`); content-URI WorkManager trigger plus a ContentObserver in full mode; hash-before-upload dedupe across devices; device policy (Wi-Fi, data saver, charging, battery, thermal) in `domain/device.py`; user-initiated data transfer job / `dataSync` service with 1 Hz progress and Pause; Liberar espacio with verified sha256 and the system delete request; Quick Settings tile; positional Paging 3 timeline backed by `GET /photos/timeline/index`; sticky month header, day headers with select-all, fast scroller with year ticks, pinch density 2/3/5/8, long-press drag range select with auto-scroll; Coil disk cache served before the engine is up; viewer with shared element, thumbnail → preview → original, Telephoto zoom, Media3 streaming with Range, PiP, info sheet with EXIF and `geo:` intent; optimistic favourite/trash/rename with undo.

**Defects and gaps (each one is owned by a work item below):**

| # | Area | Finding | Evidence |
|---|---|---|---|
| G1 | Metadata | HEIC/HEIF (and MOV) are sniffed as `video/mp4`, so iPhone and many Android photos are stored as VIDEO, EXIF is never read, and a video thumbnail is attempted. `pillow-heif` is not a dependency on desktop. | `adapters/media/metadata.py:75-79`, `apps/api/pyproject.toml` |
| G2 | Metadata | EXIF `DateTimeOriginal` is local wall time but is stored as UTC; `OffsetTime*` is ignored. MediaStore `DATE_TAKEN` is a true UTC instant. Grouping, the month index, "Hoy/Ayer" and the client all use the UTC date. Evening photos in the Americas land on the next day. | `metadata.py:132-140`, `adapters/repositories/assets.py:127,143`, Android `MediaFormat.kt:14-19` |
| G3 | Metadata | No capture date for videos (ffprobe `creation_time`, QuickTime `creationdate`), no filename patterns (`IMG_`, `PXL_`, `VID_`, `Screenshot_`, WhatsApp `IMG-YYYYMMDD-WA`), no file mtime fallback. Folder-backup videos sort by upload time. | `generator.py:177-193`, `backup.py:634-640` |
| G4 | Metadata | No columns for original width/height, duration, GPS, time zone. `duration_ms` is in the response but never filled. Phone `MediaItem` width/height/duration and `BridgeMediaMetadataReader` are thrown away. | `infrastructure/db/models.py:41-66`, `adapters/android/media_tools.py:132-151` |
| G5 | Organisation | Phone backup files go to `Del teléfono/<device>/<bucket>`; folder-backup photos get `folder_id=None` and appear at the Drive root; manual photo uploads have no folder. Three different rules. | `backup.py:663,801-811` |
| G6 | Organisation | A duplicate upload is not filed into the requested folder; re-backing up a trashed photo creates a second asset (trash ignored by dedupe). | `application/upload.py:79-91`, `models.py:45` |
| G7 | Folder choice | "Recommended" is a name match on `camera/cámara/screenshots/capturas`; Screenshots is preselected; no classification of messaging/app/download folders; empty buckets are dropped, so an empty camera roll enables nothing and nothing auto-adds the camera folder later. | `adapters/android/media_store.py:15,77-99`, `BackupViewModel.kt:307-324` |
| G8 | Background | Every background run rescans every bucket in full; the incremental `changes(sinceGeneration)` bridge is never called; each new item is read twice (hash, then staging copy); the content trigger cold-starts Chaquopy even with backup off; the transfer `JobInfo` is not persisted, so an initial backup does not resume as a transfer after reboot; no ETA. | `storage_pipeline.py:174-176`, `MediaStoreSource.kt:169-182`, `backup.py:730-784`, `Workers.kt:43-56`, `Transfers.kt:63-67` |
| G9 | Manual upload | Fotos' photo picker uploads one by one inside `viewModelScope` (dies with the screen, no progress), bypassing `UploadCoordinator` that Archivos uses. Setup has no "Incluir videos". | `PhotosViewModel.kt:168-179`, `BackupScreens.kt:183-197` |
| G10 | Gallery API | Timeline has no filters (type, favourites, album, device); Favoritos/Videos are filtered on the phone over ≤ 2,000 items; album detail is N+1 fetches repeated on each invalidation; "select all" only selects loaded items; day groups split across pages; invalidation has no debounce and refetches the month index during a backup. | `routes.py:498-531`, `TimelinePositional.kt:133-158`, `CollectionsViewModels.kt:141-156`, `Invalidation.kt:33-42` |
| G11 | Gallery UX | No low-res placeholder (flat `sunken` tile), no "Añadido desde", no upload % on the storage line, no Motion Photo playback, no "on this day" surface. | `designsystem/.../Media.kt:74-97`, `LibraryScreens.kt:172-215` |
| G12 | Web | Photos loads only the first 60 items (`next_cursor` unused), is not virtualised, ignores the month index; favourites filter only the loaded page. | `apps/web/src/features/photos/PhotosPage.tsx:66`, `PhotoGrid.tsx:12-25` |
| G13 | Perf proof | Jank, thumbnail latency and battery budgets (`product/android.md` §13) were never measured on physical devices. | `docs/dev/android-performance.md` |

## Product contract

### 1. Choosing what to back up (Android)

The setup step (`product/android.md` §4.1 step 4) and Ajustes › Respaldo › Carpetas share one screen, **Elige qué respaldar**:

```txt
┌ Elige qué respaldar ───────────────────────────┐
│ RECOMENDADO                                     │
│ [■■■■] Cámara               3.412 · 18,2 GB  ●  │  preselected switch
│        Fotos y videos que haces con el teléfono │
│                                                 │
│ OTRAS CARPETAS                                  │
│ [■■■■] Capturas de pantalla   880 · 1,1 GB   ○  │
│ [■■■■] WhatsApp Images      6.104 · 4,9 GB   ○  │
│        Suele tener memes y fotos reenviadas     │
│ [■■■■] Telegram               410 · 0,6 GB   ○  │
│ [■■■■] Descargas               95 · 0,2 GB   ○  │
│ [■■■■] Instagram               61 · 0,1 GB   ○  │
│                                    Ver todas (4)│
├─────────────────────────────────────────────────┤
│ ☑ Incluir videos   ☑ Solo con Wi-Fi             │
│ Se respaldarán 3.412 elementos · 18,2 GB        │
│ [        Respaldar 3.412 elementos            ] │
└─────────────────────────────────────────────────┘
```

- **Classification by path, not by name** (pure domain function `classify_bucket(relative_path, bucket_name) -> BucketKind`, table-driven, tested with real OEM paths): `camera` = `DCIM/Camera`, `DCIM/100ANDRO`, `DCIM/100MEDIA`, OEM `DCIM/*` siblings that hold camera output (Samsung, Xiaomi, Huawei, OnePlus, Motorola, Pixel `DCIM/Camera` incl. `PXL_*.MP.jpg`); `screenshots` = `Pictures/Screenshots`, `DCIM/Screenshots`; `screen_recordings`; `messaging` = paths under `Android/media/com.whatsapp*`, `WhatsApp/Media`, `Telegram`, `Signal`, `Messenger`; `downloads` = `Download`; `apps` = other `Pictures/<app>`, `Movies/<app>`; `other`.
- **Only `camera` is preselected (D3).** Screenshots is off and listed first among the others with no warning; `messaging` rows carry the muted hint "Suele tener memes y fotos reenviadas". Rows show a 4-thumbnail strip of the newest items, count and size, so the person sees what they are choosing. "Ver todas" expands the long tail (sorted by count).
- **Per-folder start point** (row overflow, also offered when turning on a non-camera folder with > 500 items): `Todo lo que hay` / `Solo lo nuevo desde hoy`. Lets someone keep WhatsApp going forward without uploading years of forwards. Stored as `BackupSource.since_ms` (epoch ms, nullable).
- **Empty camera roll**: the Cámara row is shown even with 0 items ("Aún no hay fotos · se respaldarán cuando hagas la primera"). The choice is stored as **intent** (`camera_auto=true` in backup policy), and any new `camera` bucket that appears later is enabled automatically. Fixes G7.
- **New folders appear** (a new app starts saving pictures): never auto-enabled. Ajustes › Respaldo shows a calm row "Hay 1 carpeta nueva: Snapseed · Revisar"; no notification.
- **Summary line and primary button** always state the effect ("Se respaldarán 3.412 elementos · 18,2 GB"), recalculated as toggles change; with Wi-Fi only, "Empezará cuando haya Wi-Fi".
- **Turning a folder off**: "Lo que ya está en tu nube se queda. Bento dejará de respaldar esta carpeta." Backup is one-way; deleting on the phone never deletes the copy (said once in the setup footer: "Si borras algo del teléfono, tu copia sigue en Bento").
- **Per-folder backup status** (count, pending, last backup) lives in Ajustes › Respaldo, not in Colecciones.
- Partial media access, location permission and notification permission keep the rules in `product/android.md` §6.

**Desktop/web (folder backup)** uses the same mental model in Ajustes › Respaldo: suggestions are `Imágenes`, the phone-import folders (`DCIM` of a connected camera/phone mount, `Pictures/<Photos app imports>`), with "Recomendada" only on folders whose content is ≥ 80 % camera-originated (EXIF `Make`/`Model` present) per a quick sample of ≤ 200 files. A second action, **Importar una carpeta una vez**, uploads a folder without watching it (old archives, a friend's USB).

### 2. Manual upload

- **Android Fotos** `+ Subir fotos` (FAB-less: top-bar action and empty state) → system photo picker (no permission) → **UploadCoordinator** background transfer, the same as Archivos: survives leaving the screen and process death, per-file progress in the upload card, failed items in Activity. Fixes G9.
- **Share to Bento** keeps `product/android.md` §4.9; media shared without a chosen folder follows the photo layout (§3), with `Añadir a álbum` available.
- **Web/desktop Fotos**: `Subir` button plus drag-and-drop onto the timeline (drop overlay "Suelta para subir 12 fotos"), uploading through the existing upload API with a progress tray.
- Manual uploads land in the timeline at their capture date (not at the top) and the progress tray offers `Ver en Fotos` that scrolls to the first uploaded item's day.
- Duplicates: "3 ya estaban en Bento" in the summary, never an error.

### 3. Folder layout (organisation)

**Decision (D1):** one date-based layout for all photo-mode media from every device and source, with the source kept as metadata, not as folders:

```txt
Fotos/
  2026/
    2026-11 noviembre/
      PXL_20261129_184512345.jpg
      IMG-20261128-WA0003.jpg
  2025/
    ...
```

- Rule (pure domain functions `photo_folder_names(local_date)` / `photo_folder_ids(local_date)`): year, then `YYYY-MM <mes>` so the names sort correctly and read naturally. Month names are the fixed Spanish names; folder ids are deterministic so two devices creating the same month converge through sync.
- The **source** (device, source kind, folder label, bucket kind) is stored on the asset (`asset_sources` table, many-to-one: the same photo backed up from two phones has two source rows and one asset). The device is shown only on demand: the viewer info sheet line "Añadido desde <dispositivo>" and the Search filter "Dispositivo". There is no "Del teléfono" collection.
- File names: the original name; on a clash inside the month folder, ` (2)` before the extension. Never rename on upload.
- **Why not by source:** `Del teléfono/<device>/<bucket>` duplicates the same day across folders, breaks when a device is renamed or replaced, and cross-device dedupe already means one asset may come from several sources. Immich, Synology Photos and PhotoPrism all default to date layouts for the same reason.
- Manual uploads from Fotos and shares without a destination use the same rule (`placement = auto`). Uploads into a folder chosen in Archivos stay where the person put them (`placement = manual`; the person's choice always wins). Drive-mode files from folder backup keep `Respaldo/<source>/<relative dirs>`.
- **Moving a photo** in Archivos is respected: Bento never moves it back. A later date edit (§4) re-places only `auto` photos, never one the person filed by hand.

### 4. Correct dates and metadata

Bento never rewrites the original file. Correctness lives in the index, which syncs.

**Capture moment** — fields on the asset: `taken_at` (UTC instant), `taken_offset_min` (nullable int), `taken_local` (naive local wall time, fixed width; the day the person lived and the sort key, used for grouping, the month index and the folder), `taken_source` (`CaptureSource`, for the info sheet and diagnostics). Resolution order, pure domain function `resolve_capture_time(evidence) -> CaptureTime`:

| Priority | Evidence | Instant | Offset |
|---|---|---|---|
| 1 | Person's edit (`Editar fecha y hora`) | as edited | as edited |
| 2 | EXIF `DateTimeOriginal` + `OffsetTimeOriginal` (+ `SubSecTimeOriginal`) | exact | exact |
| 3 | EXIF `DateTimeOriginal` without offset + MediaStore `DATE_TAKEN` | `DATE_TAKEN` | `local − DATE_TAKEN`, rounded to 15 min, accepted if within ±14 h |
| 4 | EXIF `DateTimeOriginal` without offset + GPS `GPSDateStamp/GPSTimeStamp` | GPS (UTC) | derived as in 3 |
| 5 | EXIF `DateTimeOriginal` alone | local time in the **uploading device's zone at that date** (IANA zone from the device, DST-aware) | that zone's offset, `source=exif_zone` |
| 6 | Video: QuickTime `com.apple.quicktime.creationdate` (has offset), then `creation_time` (UTC) from ffprobe or `MediaMetadataRetriever` | exact | from tag or device zone |
| 7 | MediaStore `DATE_TAKEN` alone | exact | device zone |
| 8 | File name patterns (`IMG_YYYYMMDD_HHMMSS`, `PXL_YYYYMMDD_HHMMSSmmm` (UTC), `VID_…`, `Screenshot_YYYYMMDD-HHMMSS`, `IMG-YYYYMMDD-WAnnnn` (date only, noon local), `signal-YYYY-MM-DD-HHMMSS`) | per pattern | device zone unless the pattern is UTC |
| 9 | File mtime (folder backup / SAF) — only if not newer than the upload by < 60 s (a fresh copy has no real mtime) | mtime | device zone |
| 10 | Upload time | `created_at` | device zone, `source=upload` |

Rules: sentinel dates (`0000:00:00`, `1970-01-01`, camera defaults before 1990, anything later than upload + 1 day) are discarded. Timeline order is `taken_local DESC, id DESC`; grouping and the month index use the local date of `taken_local`. "Hoy"/"Ayer" are computed against the viewer's current zone. Fixes G2/G3.

**Media facts** — columns: `width`, `height` (of the original, orientation applied), `duration_ms`, `gps_lat`, `gps_lon` (nullable, rounded to 6 decimals; never sent to any service), `camera_make`, `camera_model`, `media_subtype` (`photo | video | motion_photo | screenshot | screen_recording | panorama | burst`), `motion_video_bytes`, `thumbhash` (≤ 32 bytes, from the 256 px thumbnail), plus the person's `rotation` override. On Android, MediaStore width/height/duration and `BridgeMediaMetadataReader` feed these directly (G4).

**Formats** — sniffing reads the `ftyp` brand: `heic/heix/hevc/heim/heis/mif1/msf1` → `image/heic` or `image/heif`, `qt  ` → `video/quicktime`, `avif/avis` → `image/avif`, `mp4*/isom/iso*/M4V/3gp*` → video. `pillow-heif` joins the desktop/Docker extras (license: BSD-3 binding, libheif LGPL-3 dynamic; record in legal notices). Motion Photos (Google `MotionPhoto`/`MicroVideo` XMP, Samsung `MotionPhoto_Data`) are detected and marked `motion_photo` with the trailing video length stored; the original stays one file. RAW beyond DNG and iOS Live Photo pairing are out of scope (§Non-goals).

**Manifest/sync** — the new asset fields and `asset_sources` rows sync through the manifest (`architecture/telegram-first.md`). Edited dates and rotation are last-writer-wins fields with the edit timestamp.

**Editar fecha y hora** (viewer overflow and multi-select): date, time and zone pickers; for a selection, "Mover 12 fotos 3 h antes" (shift) or "Poner el mismo día" (set). Reversible with undo; syncs; does not touch the original file.

**Edited on the phone (D4)** — a phone photo edited in place (same MediaStore id, new bytes) stays **one** item: the new asset inherits favourite, albums, folder, placement and capture time; the previous asset goes to the Papelera (restorable for the trash retention). The info sheet shows "Versión editada · la anterior está en la Papelera" while the previous one is in trash. No version machinery.

**Duplicates and trash** — backup that meets a trashed duplicate links to it and leaves it in the Papelera (backup never resurrects a deliberate delete, never duplicates); an explicit manual upload of a trashed duplicate restores it.

### 5. Gallery: the bar to clear

Android first, then web/desktop. Items marked ✓ exist and are kept; the rest are new.

**Timeline**
- ✓ Newest first, sticky month header, day headers, pinch density, fast scroller. Change: grouped by the local day of `taken_local`. No place names (D5).
- **Placeholders:** thumbhash rendered as the tile background before the thumbnail arrives, so fast flings show colour, never grey squares. Target: no flat tile visible > 150 ms after a fling settles.
- **Phone items appear instantly:** a new camera photo is in the timeline within 2 s with the `CloudUpload` glyph (local-first ingest is already the pipeline; verify and add a journey).
- **Year view** as the densest pinch level after Month (year headers with 12-column micro tiles), so 10 years are reachable in two gestures.
- **Server-side views and filters:** `GET /photos/timeline?filter=favorites|videos|screenshots|motion|album:<id>|device:<id>` sharing one keyset cursor and the month index (`/photos/timeline/index?filter=…`). Favoritos, Videos, Capturas and album detail all reuse the same positional grid. Fixes G10 N+1.
- **Select all / select a day / select a month** work on unloaded items through a server selection token (`POST /photos/selection {filter, from_local, to_local, asset_ids}` → `{selection_id, count}`), used by bulk favourite, album add, move, trash and date edit.
- **Calm refresh:** invalidations coalesced (≤ 1 per 2 s during backup), month index refetched only when the counts change, scroll position anchored on the first visible item across refreshes.

**Viewer**
- ✓ Shared element, progressive quality, zoom, swipe-down dismiss, swipe-up info, video with PiP. New: verified reverse shared-element into the tile on dismiss; Motion Photo plays on long-press and shows a `Movimiento` toggle; storage line shows `Subiendo… 64 %`; info sheet shows `Añadido desde Pixel de Ana`, the date with its zone and, when `taken_source` is estimated (filename, file mtime, upload), a muted "Fecha estimada por el nombre del archivo · Editar"; "Versión editada · la anterior está en la Papelera" (D4).
- Rotate 90° as metadata-only orientation override (synced, no re-encode); the only image edit in scope.

**Recuerdos (D6)** — one compact, minimalist card at the top of Fotos on days with photos from the same date in earlier years: "Hace 3 años · 12 fotos". Built on the timeline index, no ML, dismissible, off switch in Ajustes.

**Search** — a "Dispositivo" filter (which device added it) joins the filters row.

**Web/desktop Fotos (G12)** — cursor-paged virtualised grid with `@tanstack/react-virtual` (already used by Drive's `VirtualGrid`), month index scrubber on the right, sticky headers, range selection with Shift-click, keyboard navigation (arrows, Enter, Space, Delete, Ctrl+A over the selection token), the same filters as Android, drag-and-drop upload, thumbhash placeholders, Recuerdos card, and the lightbox gaining arrow-key paging and the info panel with the new metadata.

**Performance proof (G13)** — the `product/android.md` §13 budgets are measured on a physical reference and floor device, plus a **side-by-side comparison** with the phone's stock gallery and Google Photos on the same device and the same 10k-item roll: cold start to grid, fling jank %, fast-scroll jump to 2019, time to first thumbnail after a fling, viewer open, 4K video start. Exit requires Bento within 1.2× of the best of the two on every row, or an accepted waiver.

### Spanish copy (source of truth; English by dictionary)

| Key | es |
|---|---|
| `backup.choose.title` | Elige qué respaldar |
| `backup.choose.recommended` | Recomendado |
| `backup.choose.others` | Otras carpetas |
| `backup.choose.camera.body` | Fotos y videos que haces con el teléfono |
| `backup.choose.camera.empty` | Aún no hay fotos · se respaldarán cuando hagas la primera |
| `backup.choose.messaging.hint` | Suele tener memes y fotos reenviadas |
| `backup.choose.since.all` / `.new` | Todo lo que hay / Solo lo nuevo desde hoy |
| `backup.choose.summary` | Se respaldarán {count} elementos · {size} |
| `backup.choose.summaryWifi` | Empezará cuando haya Wi-Fi |
| `backup.choose.includeVideos` | Incluir videos |
| `backup.choose.primary` | Respaldar {count} elementos |
| `backup.choose.oneWay` | Si borras algo del teléfono, tu copia sigue en Bento. |
| `backup.folder.off.confirm` | Lo que ya está en tu nube se queda. Bento dejará de respaldar esta carpeta. |
| `backup.newFolders` | Hay {count} carpeta nueva: {name} · Revisar |
| `backup.eta` | Respaldando {done} de {total} · faltan unos {eta} |
| `photos.upload.duplicates` | {count} ya estaban en Bento |
| `photos.upload.drop` | Suelta para subir {count} fotos |
| `viewer.info.addedFrom` | Añadido desde {device} |
| `viewer.info.estimatedDate` | Fecha estimada por {source} · Editar |
| `viewer.info.editedVersion` | Versión editada · la anterior está en la Papelera |
| `viewer.editDate.title` | Editar fecha y hora |
| `viewer.editDate.shift` | Mover {count} fotos {delta} |
| `search.filter.device` | Dispositivo |
| `memories.card` | Hace {years} años · {count} fotos |

Accessibility: every new row/switch has a TalkBack label that includes count and size; classification hints are read after the label; the summary line is a polite live region; date/time pickers are the Material 3 accessible pickers; year view tiles read "Año 2019, 2.311 fotos".

## Architecture (dependency direction unchanged)

- **Domain** (pure, no IO): `BucketKind` + `classify_bucket`, `CaptureEvidence` + `resolve_capture_time`, filename pattern table, `photo_folder_names`/`photo_folder_ids`, `MediaSubtype`, `Placement` (`auto | manual`), `AssetSource`, timeline filter spec. Exhaustive table tests, no SQLite.
- **Ports**: `MediaMetadataReader` (exists for Android; desktop adapter on Pillow/pillow-heif + ffprobe), `TimeZonePort` (device IANA zone; Android bridge + Python `zoneinfo`), `AssetSourceRepositoryPort`.
- **Application**: `PhotoPlacementService` (used by upload, folder backup, phone backup, share, Telegram imports; replaces the three rules), timeline query with filters + selection tokens + memories, `asset_sources` linking and trash-aware dedupe in `backup.py`, D4 edit replacement.
- **Adapters/infrastructure**: one Alembic migration (new asset columns, `asset_sources`, backup source/policy fields, seen buckets, MediaStore cursor), manifest mapping additions, ffprobe tag reading, thumbhash encoder, `pillow-heif` extra.
- **Android background (G8)**: Python calls `changes(sinceGeneration)` and stores the last generation per volume; full bucket rescans only on the 12 h reconcile, on app open after > 12 h, and after permission changes; single read per new item (hash while copying to staging, link and drop the staging file if the hash exists); `BackupWorker` returns early without starting the engine when backup is off or no source is enabled (checked from a DataStore mirror of the policy); transfer job persisted (`setPersisted(true)`, `RECEIVE_BOOT_COMPLETED`) so the initial backup resumes after reboot; ETA from a 2-minute throughput window.

## Stages

Wave-based execution: the orchestrator briefs agents inline (no prompt files), gives each one exclusive owned paths, and verifies each wave in one burst (`api/photo-backup-contract.md` §6).

### Stage 27 — Contracts (done)

`api/photo-backup-contract.md`, the pure domain modules (`domain/{photo_time,photo_layout,media_buckets,asset_sources}.py`) with their unit tests, and the amended binding docs. Owner decisions D1-D6 recorded below.

### Stage 28 — Backend (parallel, non-overlapping)

| Agent | Owns |
|---|---|
| media-metadata | `adapters/media/**` (sniffing, EXIF/XMP, ffprobe tags, thumbhash, motion photo detection), `adapters/android/media_tools.py`, `application/ingestion/**` metadata wiring, the Alembic migration, `infrastructure/db/models.py` (asset columns), `adapters/sync/mapping.py` (new fields), `pyproject.toml` extra + lock |
| placement-backup | `application/backup.py`, `application/upload.py`, `PhotoPlacementService`, `asset_sources` repository, trash-aware dedupe, D4 edit replacement, `adapters/android/media_store.py` (classification, generation diff, single read), `routes_backup.py` (+ response models so Android DTOs are generated, not hand-written) |
| timeline-api | `adapters/repositories/assets.py` timeline/index queries, `routes.py` photo routes (filters, selection tokens, album timeline, date edit, rotate, memories, motion), search `device_id` filter, `export_openapi.py` snapshot |

Exit: backend suite green.

### Stage 29 — Clients (parallel)

| Agent | Owns |
|---|---|
| android-backup-ux | `feature/settings` backup screens (Elige qué respaldar, since, new folders, ETA, Incluir videos, per-folder status), `feature/onboarding` backup step, `core/background` (early-exit, persisted job, ETA), `core/engine` bridge (`changes`, zone provider) |
| android-gallery | `feature/photos`, `feature/viewer`, `feature/collections`, `feature/search` (Dispositivo), `core/data` paging/filters/selection/invalidation, `core/designsystem` thumbhash tile, photo-picker upload via `UploadCoordinator` |
| web-gallery | `apps/web/src/features/photos/**`, `apps/web/src/api/photos.ts`, web backup settings (folder recommendation, Importar una vez), i18n dictionaries for the new keys, `apps/desktop` folder picker only if a new IPC is needed |

Exit: journeys below automated and green; Roborazzi light/dark/200 % for every new screen; web Vitest + Playwright journeys green.

### Stage 30 — Proof on real devices and release

| Agent | Owns |
|---|---|
| photo-hardening | `apps/android/benchmark/**` new benchmarks (year view jump, thumbhash fling, filter switch), `docs/dev/android-performance.md`, `orchestration/execution/evidence/photo-backup-*.md`, user docs `docs/user/{es,en}/` backup and photos pages, CHANGELOG entry |

Exit: §13 budgets and the side-by-side comparison on the physical reference and floor device (owner runs them; agent prepares the script and the evidence template); 18k-item initial backup on a real phone with real Telegram survives a reboot and a network drop; battery ≤ 1 %/day idle measured over 24 h.

## New journeys (add to `testing/android-journeys.md` and web critical journeys)

| # | Journey | Asserts |
|---|---|---|
| P1 | Fresh setup on a phone with Camera, Screenshots, WhatsApp Images | Only Cámara preselected; summary count/size correct; WhatsApp shows the hint; nothing outside Cámara uploads. |
| P2 | Empty camera roll, backup on, take the first photo | Cámara auto-enabled; photo in timeline < 2 s with pending glyph; uploaded on Wi-Fi. |
| P3 | Enable WhatsApp with "Solo lo nuevo" | Existing items skipped; a new received image backs up. |
| P4 | Evening photo at 21:30 in Bogotá (UTC-5) | Grouped under its local day on phone, web and a second device; folder `Fotos/<año>/<mes>` of the local day. |
| P5 | HEIC from iPhone via folder backup on desktop | Kind photo, EXIF read, correct date, thumbnail, viewer. |
| P6 | WhatsApp JPEG without EXIF | Date from filename, info sheet says "Fecha estimada", Editar fecha moves it in the timeline without moving a manually filed copy. |
| P7 | Same photo from two phones | One asset, two sources; the info sheet lists both devices; Search "Dispositivo" finds it for either. |
| P8 | Trash a photo, phone backup sees it again | Not duplicated; stays in trash (backup never resurrects a deliberate delete) unless the person restores. |
| P9 | Pick 40 photos in Fotos and leave the app | Upload completes in background with progress; process death resumes. |
| P10 | 18k initial backup, reboot mid-way | Resumes as a transfer with notification and ETA. |
| P11 | Select a whole month (unloaded) → add to album | Count matches server; album timeline pages. |
| P12 | Edit a backed-up photo in the phone's gallery | One item in the timeline with the new bytes, same favourite/albums/date; info sheet says "Versión editada"; the previous one is in Papelera. |
| P13 | Web: 30k library | Scroll to 2018 via scrubber, Shift-select range, drag-and-drop 20 files. |

## Decisions (owner, 2026-11-29)

- **D1 Folder layout.** One date layout `Fotos/<YYYY>/<YYYY-MM mes>` for all photo-mode media from every device. The source device is metadata shown only on demand (viewer info sheet line, Search filter "Dispositivo"). Colecciones › "Del teléfono" is removed; per-folder backup status lives in Ajustes › Respaldo.
- **D2 Existing libraries.** No migration, backfill or reorganisation of existing libraries; no legacy cursor/offset support.
- **D3 Screenshots default.** Off; only `camera` buckets are recommended and preselected.
- **D4 Edited photos on the phone** (same MediaStore id, new bytes). One item: the new asset inherits favourite, albums, folder, placement and capture time; the old asset goes to the Papelera (restorable for the trash retention). The info sheet shows "Versión editada · la anterior está en la Papelera" while the old one is in trash. No version machinery.
- **D5 Place names.** None; coordinates + `Abrir en Mapas` only.
- **D6 Recuerdos card.** One compact "Hace N años" card, minimalist, dismissible, with an off switch.

## Non-goals

Photo editing beyond rotate and date/time (no filters, crop, retouch); face recognition and people (product non-goal); place names and reverse geocoding; maps view; video scrubbing thumbnails (deferred); migration, backfill or reorganisation of existing libraries; RAW formats other than DNG; iOS Live Photo pairing (no iOS app); shared albums and partner sharing (`product/telegram-first-experience.md` deferred); deleting phone originals automatically; two-way sync of deletions.

## Risks

- **Time zone evidence is sometimes wrong** (camera clock never set): `taken_source` is visible and Editar fecha (incl. bulk shift) is the escape hatch.
- **OEM camera paths** vary: the classifier table is data, fixed by a one-line change; the "Ver todas" list always lets the person enable a misclassified folder.
- **Chaquopy cold starts** dominate battery: the early-exit and generation diff are the main levers; measure before/after on the floor device.
- **`pillow-heif` wheels** on all desktop targets (linux arm64, win arm64): verify in Stage 28; fallback is the Kotlin path on Android plus ffmpeg's HEIF decoder for desktop thumbnails.

## Status

In progress since 2026-11-29 on branch `feature/photo-backup`. Stage 27 (contracts) done.

## Status (2026-11-30, orchestrator)

Implemented on `feature/photo-backup` (uncommitted at the time of writing) in three writing waves (≈30 agents) plus fix waves:

- **Backend:** capture-time resolution, HEIC/HEIF/MOV sniffing + `pillow-heif`, EXIF/XMP/video tags, Motion Photos, ThumbHash, date layout `Fotos/<YYYY>/<YYYY-MM mes>` with deterministic folder ids, AUTO/MANUAL placement, trashed-duplicate rules, D4 edits, `asset_sources` (synced), bucket classification, camera_auto/since/include_videos, incremental MediaStore scan, single read, import-once, timeline filters/selection/bulk/date edit/rotate/memories/motion endpoints, search `device_id`. Migration `0011_photo_backup`.
- **Android:** "Elige qué respaldar", BackupPrefsMirror early exit, persisted transfer job + boot receiver, ETA, filters, year view, Recuerdos card (+ Ajustes switch, exact jump), selection tokens, shared EditDateSheet, viewer info (zone, estimated date, Añadido desde, edited version), rotate, Motion Photo playback, Del teléfono removed, Dispositivo search filter, photo-picker uploads via UploadCoordinator (moved to core/data), journeys P1-P4/P6/P8/P9/P11/P12 written.
- **Web:** paged virtualised timeline with scrubber, filters, selection + bulk, Recuerdos, drag-and-drop uploads, lightbox info/edit date/rotate/motion, album page on the timeline, device filter, backup recommendations + import once.

Verification: backend 2295 passed; web tsc + 390 vitest + vite build; Android compile (main/unit/androidTest/benchmark), ktlint, detekt, 880+ JVM tests, Roborazzi (goldens re-recorded), OpenAPI drift, assembleDebug — all green.

Not run yet: instrumented journeys on the emulator; Stage 30 physical-device budgets and the side-by-side comparison (owner); P5/P7/P10/P13 automation.

# Photo Backup and Gallery

Design document for photo backup, organisation and the gallery.

Goal: phone and computer photo backup that a non-technical person trusts on day one, and a gallery that holds its own next to the phone's stock gallery and Google Photos (editing is the [photo editor](photo-editor.md)). Concretely:

1. **Automatic backup** of the folders the person chooses. Camera folders are recommended and preselected. Everything else (WhatsApp, Telegram, memes, downloads, screenshots) is visible but opt-in, so junk is never uploaded by default.
2. **Manual upload** from every surface (Fotos, Archivos, share sheet, web/desktop drag and drop), with the same background reliability as automatic backup.
3. **Correct metadata**: the original bytes are stored untouched (EXIF, GPS, Motion Photo payloads), and Bento's index has the right capture moment, the right local day, dimensions, duration and type for every photo and video.
4. **Tidy organisation**: backed-up media lands in one predictable folder layout in Archivos, the same on every device and backup source.
5. **Gallery excellence**: newest-first timeline grouped by the day the person lived, instant scrolling through 100k items, and the everyday gestures and views people expect from a modern gallery, on Android first, then web/desktop.

Implementation contract (names, fields, signatures, routes): [`api/photo-backup-contract.md`](../api/photo-backup-contract.md). Binding docs this design amends: `product/android.md` §3, §4.3, §4.4, §4.7, §4.8, §5, `api/android-endpoints.md` §3/§5, `api/asset-upload-contract.md`, `architecture/telegram-first.md` (manifest fields), `testing/android-journeys.md`. It shipped before any release, so it has no migration of pre-existing libraries and no legacy fallbacks (D2).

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
- **Empty camera roll**: the Cámara row is shown even with 0 items ("Aún no hay fotos · se respaldarán cuando hagas la primera"). The choice is stored as **intent** (`camera_auto=true` in backup policy), and any new `camera` bucket that appears later is enabled automatically. Fixes G7. Because `camera_auto` is on by default, the engine can add the camera folder while the chooser is open (the first photo lands meanwhile); applying then re-plans once against the saved folders instead of failing on the duplicate.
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
| 7 | Sidecar file (Google Takeout `photoTakenTime`, `takeout-import.md`) | exact | device zone, `source=sidecar` |
| 8 | MediaStore `DATE_TAKEN` alone | exact | device zone |
| 9 | File name patterns (`IMG_YYYYMMDD_HHMMSS`, `PXL_YYYYMMDD_HHMMSSmmm` (UTC), `VID_…`, `Screenshot_YYYYMMDD-HHMMSS`, `IMG-YYYYMMDD-WAnnnn` (date only, noon local), `signal-YYYY-MM-DD-HHMMSS`) | per pattern | device zone unless the pattern is UTC |
| 10 | File mtime (folder backup / SAF) — only if not newer than the upload by < 60 s (a fresh copy has no real mtime) | mtime | device zone |
| 11 | Upload time | `created_at` | device zone, `source=upload` |

Rules: sentinel dates (`0000:00:00`, `1970-01-01`, camera defaults before 1990, anything later than upload + 1 day) are discarded. Timeline order is `taken_local DESC, id DESC`; grouping and the month index use the local date of `taken_local`. "Hoy"/"Ayer" are computed against the viewer's current zone. Fixes G2/G3.

**Media facts** — columns: `width`, `height` (of the original, orientation applied), `duration_ms`, `gps_lat`, `gps_lon` (nullable, rounded to 6 decimals; never sent to any service), `camera_make`, `camera_model`, `media_subtype` (`photo | video | motion_photo | screenshot | screen_recording | panorama | burst`), `motion_video_bytes`, `thumbhash` (≤ 32 bytes, from the 256 px thumbnail), plus the person's `rotation` override. On Android, MediaStore width/height/duration and `BridgeMediaMetadataReader` feed these directly (G4).

**Formats** — sniffing reads the `ftyp` brand: `heic/heix/hevc/heim/heis/mif1/msf1` → `image/heic` or `image/heif`, `qt  ` → `video/quicktime`, `avif/avis` → `image/avif`, `mp4*/isom/iso*/M4V/3gp*` → video. HEIF/HEIC decodes through libheif (`libheif-rs`, the engine's `heif` feature on desktop, CLI and Docker; libheif and libde265 LGPL-3, linked dynamically; recorded in the legal notices). Motion Photos (Google `MotionPhoto`/`MicroVideo` XMP, Samsung `MotionPhoto_Data`) are detected and marked `motion_photo` with the trailing video length stored; the original stays one file. RAW beyond DNG and iOS Live Photo pairing are out of scope (§Non-goals).

**Manifest/sync** — the photo asset fields and `asset_sources` rows sync through the manifest (`architecture/telegram-first.md`). Edited dates and rotation are last-writer-wins fields with the edit timestamp.

**Editar fecha y hora** (viewer overflow and multi-select): date, time and zone pickers; for a selection, "Mover 12 fotos 3 h antes" (shift) or "Poner el mismo día" (set). Reversible with undo; syncs; does not touch the original file.

**Edited on the phone (D4)** — a phone photo edited in place (same MediaStore id, new bytes) stays **one** item: the new asset inherits favourite, albums, folder, placement and capture time; the previous asset goes to the Papelera (restorable for the trash retention). The info sheet shows "Versión editada · la anterior está en la Papelera" while the previous one is in trash. No version machinery.

**Duplicates and trash** — backup that meets a trashed duplicate links to it and leaves it in the Papelera (backup never resurrects a deliberate delete, never duplicates); an explicit manual upload of a trashed duplicate restores it.

### 5. Gallery: the bar to clear

Android first, then web/desktop.

**Timeline**
- Newest first, sticky month header, day headers, pinch density 2/3/5/8, fast scroller with year ticks, grouped by the local day of `taken_local`. No place names (D5).
- **Placeholders:** thumbhash rendered as the tile background before the thumbnail arrives, so fast flings show colour, never grey squares. Target: no flat tile visible > 150 ms after a fling settles.
- **Phone items appear instantly:** a new camera photo is in the timeline within 2 s with the `CloudUpload` glyph (local-first ingest; journey P2).
- **Year view** as the densest pinch level after Month (year headers with 12-column micro tiles), so 10 years are reachable in two gestures.
- **Server-side views and filters:** `GET /photos/timeline?filter=favorites|videos|screenshots|motion|album:<id>|device:<id>` sharing one keyset cursor and the month index (`/photos/timeline/index?filter=…`). Favoritos, Videos, Capturas and album detail all reuse the same positional grid.
- **Select all / select a day / select a month** work on unloaded items through a server selection token (`POST /photos/selection {filter, from_local, to_local, asset_ids}` → `{selection_id, count}`), used by bulk favourite, album add, move, trash and date edit.
- **Calm refresh:** invalidations coalesced (≤ 1 per 2 s during backup), month index refetched only when the counts change, scroll position anchored on the first visible item across refreshes.

**Viewer**
- Shared element, progressive quality (thumbnail → preview → original), zoom, swipe-down dismiss, swipe-up info, video with PiP; reverse shared-element into the tile on dismiss; Motion Photo plays on long-press and shows a `Movimiento` toggle; storage line shows `Subiendo… 64 %`; info sheet shows `Añadido desde Pixel de Ana`, the date with its zone and, when `taken_source` is estimated (filename, file mtime, upload), a muted "Fecha estimada por el nombre del archivo · Editar"; "Versión editada · la anterior está en la Papelera" (D4).
- Rotate 90° as metadata-only orientation override (synced, no re-encode). Crop, markup and redaction are the [photo editor](photo-editor.md), which saves a copy and never changes the original.

**Recuerdos (D6)** — one compact, minimalist card at the top of Fotos on days with photos from the same date in earlier years: "Hace 3 años · 12 fotos". Built on the timeline index, no ML, dismissible, off switch in Ajustes.

**Search** — a "Dispositivo" filter (which device added it) joins the filters row.

**Web/desktop Fotos** — cursor-paged virtualised grid (`features/photos/PhotoGrid.tsx`, no virtualization library), month index scrubber on the right, sticky headers, range selection with Shift-click, keyboard navigation (arrows, Enter, Space, Delete, Ctrl+A over the selection token), the same filters as Android, drag-and-drop upload, thumbhash placeholders, Recuerdos card, and the lightbox with arrow-key paging and the info panel with the photo metadata.

**Web/desktop viewer** — the lightbox (`features/photos/PhotoLightbox.tsx`, `viewer/MediaStage.tsx`) gives every item a fixed box from its stored width and height (`viewer/fitBox.ts`: fit to the stage, never upscaled, rotation override swaps it) before any pixel arrives. Photos stack the ThumbHash, the 256 px grid thumbnail (already in the HTTP cache) and the 1600 px preview, which fades in only once loaded; a spinner appears if it takes over 400 ms. Videos use the custom player at the same fixed size with the 1024 px poster; it streams the original when it is on this device (`locally_available`), else the video's 720p playback copy (`playback_url`) when one exists, else the original, and if the copy fails to load it switches once to the original at the same position (`videoSourceFor` in `api/photos.ts`; no quality switch, "Download" always gives the original; see [video playback copies](../architecture/video-playback-copies.md)). Once the current preview loads, the previews of the next, previous, next + 1 and previous − 1 items are warmed two at a time (`viewer/usePreloadNeighbors.ts`; the poster for videos, never the whole stream), and the next and previous videos that stream from a playback copy get its first 1 MiB requested at low priority (`Range: bytes=0-1048575`, aborted when the neighbours change) so arrowing onto them starts at once.

**Web/desktop slideshow (Presentación)** — `features/photos/slideshow/`. Started from an album or Favoritos (toolbar button: the whole view, paged from the timeline API 200 at a time, at most 2,000 photos), from the Recuerdos card (that memory's day, from its cursor) or from the viewer's toolbar (the same loaded list the viewer pages through, starting at the open photo; on exit the viewer comes back on the photo last shown). Full screen through the Fullscreen API (a full-window overlay when it is refused; leaving fullscreen from outside ends it), with a screen wake lock where available. It shows previews only, never originals, and leaves videos out (no muted playback: a slideshow is stills, the viewer plays videos). The next photo's preview is loaded and decoded before the move, so there is never a blank frame; a preview that fails is skipped in the direction of travel. Crossfade of 700 ms (a plain cut with `prefers-reduced-motion`); 3, 5 (default) or 10 s per photo, counted from when the photo is on screen; shuffle starts from the current photo; it loops at the end. Space plays/pauses (a focused control keeps Space), ← → move, Esc exits; the controls fade after 2 s without input while playing and return on mouse move or a key. The order, shuffle, timer and skipping live in `slideshowModel.ts` and `useSlideshow.ts`.

**Limpieza (guided cleanup, web/desktop)** — Fotos › Limpieza (`/photos/cleanup`, a toolbar button on the main
timeline) proposes what could go to the Papelera, in three reviews: **Fotos parecidas** (near-identical photos:
bursts, re-sends, light edits), **Capturas de pantalla** older than 30 days grouped by local month, and **Videos
grandes** biggest first. Each review is groups of thumbnails with a suggested selection: in a similar group the photo
to keep (favourite first, then most pixels, biggest file, oldest capture) is marked "Mejor" and the others are
preselected; old screenshots are preselected; videos are not. Favourites are never preselected. The footer shows how
many items are chosen and the space they free; "Mover a la papelera" is the ordinary bulk trash (`POST /photos/bulk`,
recoverable), never a permanent delete. Every tile is a real checkbox (keyboard and screen readers).
- *Similarity.* A 64-bit difference hash (dHash: the 256 px thumbnail turned grey and area-averaged to 9×8, one bit per
  "darker than its right neighbour") per photo, in the device-local table `asset_dhashes` (migration
  `0021_asset_dhashes`, never synced; a `NULL` hash means the thumbnail could not be decoded). Photos at most 7 bits
  apart (`SIMILAR_MAX_DISTANCE`, tuned by the tests in `bento-domain/src/cleanup.rs` and
  `bento-adapters/src/media/perceptual_hash.rs`: re-encodes, a +25 brightness edit, a 2 % crop and a resize stay
  within it, distinct scenes do not) join one group, transitively. Grouping compares only photos that share one of 8
  bands of 8 bits (pigeonhole), so 50k photos stay well under a second; screenshots and videos are left out of it.
- *Analysis.* Hashes are computed lazily: each `GET /photos/cleanup?kind=similar` hashes up to 300 unhashed photos
  (at most 3 s, newest first, from the local or cached thumbnail, else its thumbnail pack) and returns how many are
  `pending`; the page asks again while each call makes progress. A thumbnail that cannot be fetched now is skipped
  until the engine restarts.
- *Architecture.* Domain `cleanup.rs` (hash, distance, grouping, keep choice, screenshot months, limits), ports
  `CleanupRepositoryPort` + `ThumbnailHashPort`, application `CleanupUseCases`, adapters `SQLiteCleanupRepository` +
  `perceptual_hash.rs`, infrastructure `ThumbnailDhashReader`; web `features/cleanup` (model, `useCleanup`, page).
- *Not yet.* Android, a background job that hashes the whole library ahead of time, hashing at thumbnail generation.

**Performance proof** — the `product/android.md` §13 budgets are measured on a physical reference and floor device, plus a **side-by-side comparison** with the phone's stock gallery and Google Photos on the same device and the same 10k-item roll: cold start to grid, fling jank %, fast-scroll jump to 2019, time to first thumbnail after a fling, viewer open, 4K video start. The target is Bento within 1.2× of the best of the two on every row, or an accepted waiver.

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
| `viewer.loadingPreview` | Cargando foto… |
| `viewer.video.play` / `.pause` | Reproducir / Pausar |
| `viewer.video.mute` / `.unmute` / `.volume` | Silenciar / Activar sonido / Volumen |
| `viewer.video.seek` | Posición del video |
| `viewer.video.fullscreen` / `.exitFullscreen` | Pantalla completa / Salir de pantalla completa |
| `viewer.video.speed` / `.speedNormal` | Velocidad / Normal |
| `viewer.video.buffering` | Cargando video… |
| `viewer.video.bufferedPercent` | {percent} % cargado |
| `viewer.video.error` / `.retry` / `.download` | No se pudo reproducir el video / Reintentar / Descargar original |
| `search.filter.device` | Dispositivo |
| `memories.card` | Hace {years} años · {count} fotos |
| `slideshow.start` / `.startFromHere` / `.playMemory` | Presentación / Presentación desde esta foto / Ver como presentación |

Accessibility: every row/switch has a TalkBack label that includes count and size; classification hints are read after the label; the summary line is a polite live region; date/time pickers are the Material 3 accessible pickers; year view tiles read "Año 2019, 2.311 fotos".

## Architecture (dependency direction unchanged)

- **Domain** (pure, no IO): `BucketKind` + `classify_bucket`, `CaptureEvidence` + `resolve_capture_time`, filename pattern table, `photo_folder_names`/`photo_folder_ids`, `MediaSubtype`, `Placement` (`auto | manual`), `AssetSource`, timeline filter spec. Exhaustive table tests, no SQLite.
- **Ports**: `MediaMetadataReader` (exists for Android; desktop adapter on the `image` crate, libheif + ffprobe), `TimeZonePort` (device IANA zone; Android bridge + the system `zoneinfo` database; on Windows, the system setting + a database built into the engine), `AssetSourceRepositoryPort`.
- **Application**: `PhotoPlacementService` (one placement rule for upload, folder backup, phone backup, share, Telegram imports), timeline query with filters + selection tokens + memories, `asset_sources` linking and trash-aware dedupe in `bento-application/src/backup.rs`, D4 edit replacement.
- **Adapters/infrastructure**: migration `0011_photo_backup` (asset columns, `asset_sources`, backup source/policy fields, seen buckets, MediaStore cursor), manifest mapping additions, ffprobe tag reading, thumbhash encoder, libheif decoding.
- **Android background**: the engine calls `changes(sinceGeneration)` and stores the last generation per volume; full bucket rescans only on the 12 h reconcile, on app open after > 12 h, and after permission changes; single read per new item (hash while copying to staging, link and drop the staging file if the hash exists); `BackupWorker` returns early without starting the engine when backup is off or no source is enabled (checked from a DataStore mirror of the policy); transfer job persisted (`setPersisted(true)`, `RECEIVE_BOOT_COMPLETED`) so the initial backup resumes after reboot; ETA from a 2-minute throughput window.

## Journeys (see `testing/android-journeys.md` and the web critical journeys)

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

## Decisions (maintainer, 2026-11-29)

- **D1 Folder layout.** One date layout `Fotos/<YYYY>/<YYYY-MM mes>` for all photo-mode media from every device. The source device is metadata shown only on demand (viewer info sheet line, Search filter "Dispositivo"). Colecciones › "Del teléfono" is removed; per-folder backup status lives in Ajustes › Respaldo.
- **D2 Existing libraries.** No migration, backfill or reorganisation of existing libraries; no legacy cursor/offset support.
- **D3 Screenshots default.** Off; only `camera` buckets are recommended and preselected.
- **D4 Edited photos on the phone** (same MediaStore id, new bytes). One item: the new asset inherits favourite, albums, folder, placement and capture time; the old asset goes to the Papelera (restorable for the trash retention). The info sheet shows "Versión editada · la anterior está en la Papelera" while the old one is in trash. No version machinery.
- **D5 Place names.** None; coordinates + `Abrir en Mapas` only.
- **D6 Recuerdos card.** One compact "Hace N años" card, minimalist, dismissible, with an off switch.

## Non-goals

Photo editing beyond rotate, date/time and the [photo editor](photo-editor.md)'s crop and markup (no filters, retouch); face recognition and people (product non-goal); place names and reverse geocoding; maps view; video scrubbing thumbnails (deferred); migration, backfill or reorganisation of existing libraries; RAW formats other than DNG; iOS Live Photo pairing (no iOS app); shared albums and partner sharing (`product/telegram-first-experience.md` deferred); deleting phone originals automatically; two-way sync of deletions.

## Risks

- **Time zone evidence is sometimes wrong** (camera clock never set): `taken_source` is visible and Editar fecha (incl. bulk shift) is the escape hatch.
- **OEM camera paths** vary: the classifier table is data, fixed by a one-line change; the "Ver todas" list always lets the person enable a misclassified folder.
- **Engine cold starts** dominate battery (measured with the former Chaquopy engine; re-measure on the Rust engine): the early-exit and generation diff are the main levers; measure before/after on the floor device.
- **libheif builds** on all desktop targets (linux arm64, win arm64; `scripts/build-libheif.sh`, vcpkg on Windows): verify per platform; fallback is the Kotlin path on Android plus ffmpeg's HEIF decoder for desktop thumbnails.

## Pending

- The physical-device budgets and the side-by-side comparison from "Performance proof" (maintainer: 18k-item initial
  backup on a real phone with real Telegram surviving a reboot and a network drop, idle battery at most 1 %/day over
  24 h); see `dev/android-performance.md`.
- P5, P7, P10 and P13 are not automated (desktop HEIC folder backup, two phones, a real reboot, web at 30k items); the
  others run as emulator journeys (`PhotoBackupJourneysTest`, `PhotoGalleryJourneysTest`).

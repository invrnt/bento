# Thumbnails, Previews and Thumbnail Packs

Authoritative contract for derivative media formats, upload priority, sync visibility, encrypted thumbnail packs (`.tpack`), HTTP serving, and MTProto download scheduling.

Related contracts: [`telegram-first.md`](telegram-first.md) (v2 blob encryption, Sync protocol, rate limits), [`../api/android-endpoints.md`](../api/android-endpoints.md) §5, [`../api/photo-backup-contract.md`](../api/photo-backup-contract.md).

## Goals and Budgets

- **Instant 0 ms placeholder:** every photo and video carries a synced `thumbhash` (~25–32 B on `asset`).
- **Tiny grid thumbnails:** each grid micro-thumbnail is **256 px** (longest side) in lossy **WebP Q=65**, targeting **3–6 KB** per item (vs ~14 KB JPEG 256 px or ~154 KB JPEG 1024 px).
- **Hundreds at once on slow links:** a newly paired or cold-cache device fetches the top **160–200** thumbnails of the timeline in **1 MTProto download** (~550–800 KB encrypted `.tpack`) — **≤ 4 s** on a 2 Mbps link instead of hundreds of sequential RPCs.
- **Newest-first availability:** during initial backup, the newest photos (`taken_local DESC`) have their micro-thumbnails uploaded before older items and before large originals/previews, so the top of the timeline populates first on peer devices.
- **Zero broken remote thumbnail refs:** a `thumbnail` row is never synced while its `blob_ref` is still local-only (`local_*`).

## 1. Derivative Tiers

Every media asset (`image`, `video`, `pdf`) produces at most **two** derived blobs plus the inline `thumbhash`:

| Tier | `BlobKind` | Max side | Format & quality | Target size | Consumers |
|---|---|---|---|---|---|
| Placeholder | `assets.thumbhash` | ≤ 100 px input | ThumbHash base64 | ~25–32 B | Instant background fill in all grids |
| Micro | `thumbnail` | **256 px** | **WebP lossy Q=65** (fallback JPEG Q=72) | **3–6 KB** | Photo grids, album covers, search, Drive list, viewer first-paint |
| Preview | `preview` | **1600 px** (image/PDF), **1024 px** (video poster) | **WebP lossy Q=78** (image/PDF), **Q=75** (video); fallback JPEG Q=80 | **45–120 KB** | Lightbox / QuickLook / Android viewer, peer OCR |

Videos that need one also get a third, optional tier: the **playback copy** (`BlobKind::Playback`), a 720p H.264/AAC
MP4 at about 2.5 Mbps that other devices stream instead of the original. It is made later by its own
`video_playback` job (queued after the video's media processing succeeds, and by a backfill), only from an original
this device can read locally, and only while the device is charging and cool. It is stored like a preview (local blob,
`blob_refs` row, manifest `BlobStored`, `remote_upload` as `video/mp4`). See
[video-playback-copies.md](video-playback-copies.md).

Rules:
- The legacy `thumb-lg` (1024 px `BlobKind.THUMBNAIL` on Android) and `thumb-md` (512 px `BlobKind.THUMBNAIL` on desktop) variants are **retired** for new media generation. Existing 512 px / 1024 px JPEG rows in libraries remain readable.
- **Android (`AndroidMediaTools` bridge):**
  - `thumbnail(source, output, maxSide, quality, format)`, `videoFrame(source, output, maxSide, quality, atMs, format)`, and `pdfPage(source, output, page, maxSide, format)` all accept `format` (`"webp"` or `"jpeg"`, default `"webp"` for new callers; legacy 5-arg `videoFrame` / 4-arg `pdfPage` remain compatible during rollout).
  - Android uses `Bitmap.CompressFormat.WEBP_LOSSY` on API ≥ 30 and `Bitmap.CompressFormat.WEBP` on API < 30.
  - `thumbnail` and `videoFrame` compute `thumbhash` directly in Kotlin from the decoded `Bitmap` (≤ 100 px downscale, Evan Wallace reference algorithm) and include `"thumbhash": "<base64>"` in the JSON result. The engine reads it directly instead of re-opening the WebP file.
- **Desktop / CLI engine (`LocalMediaGenerator`, `bento_adapters::media::generator`):**
  - Writes WebP when lossy WebP encoding is available, otherwise JPEG (`quality=72` for micro, `quality=80` for preview). The `image` crate has only a lossless WebP encoder, so the current engine reports WebP as unsupported and writes JPEG; clients accept both MIME types.
  - Video posters via `ffmpeg` follow the same rule for the 256 px `thumbnail` and the 1024 px `preview`.
  - SVG images (recognised by content, plain or gzip) are rasterized with `resvg` on a white background at the tier's longest side; `<image>` elements may only embed `data:` URLs, never local files. Font names match installed fonts case-insensitively, common names (Helvetica, Arial, Times New Roman, Courier New) fall back to their generic family, and generic families always point at an installed font (fontconfig's choice when installed, else DejaVu, Liberation, Noto, ... or any font), so text is not dropped on systems without those fonts. Desktop OCR draws the SVG to a temporary 2400 px PNG for the `bento-ocr` helper the same way.
  - Decoding is bounded for hostile files without changing normal output: images open only through the format allowlist (`bento_adapters::media::image_formats`); an image above the pixel limit is refused from its header and the decoder's allocation limit bounds the rest (there is no scaled JPEG decode); the first PDF page renders at `min(2, 1600 / longest page side in points)`, so a huge page never produces a bitmap larger than the preview; `ffmpeg` runs with `-nostdin`, and `ffmpeg`/`ffprobe` are killed after 300 s (the job then fails and retries like any tool failure).

## 2. Upload Priority, Backup Ordering, and Sync Hold Rule

### 2.1 Upload queue priority (`StoragePipelineService`)

Lower priority integer runs first (`JobModel.priority ASC`):

| Constant | Value | Blobs |
|---|---|---|
| `REMOTE_UPLOAD_PRIORITY_THUMBNAIL` | `1` | `BlobKind.THUMBNAIL`, `BlobKind.THUMBNAIL_PACK` |
| `REMOTE_UPLOAD_PRIORITY_ORIGINAL` | `2` | `BlobKind.ORIGINAL` |
| `REMOTE_UPLOAD_PRIORITY_PREVIEW` | `3` | `BlobKind.PREVIEW`, `BlobKind.PLAYBACK` |

Thumbnails and previews waiting together go up in albums of up to 10; playback copies are large videos and always go
up on their own, under the video upload rules.

Within the same priority level, pending uploads order by the parent asset's **`taken_local DESC`** (newest first, falling back to `created_at DESC`) so the top of the timeline becomes visible on peer devices first.

### 2.2 Backup scan ordering

Initial MediaStore and folder backup scans ingest candidates **newest-first** (`DATE_TAKEN DESC, _ID DESC` on Android; newest `mtime` first on folder backup) so the most recent photos and videos are processed, thumbnailed, and uploaded first.

### 2.3 Sync hold rule for `thumbnail` and `thumbnail_pack`

Amends `telegram-first.md` § Sync capture details:

- A `SyncEntity.THUMBNAIL` upsert is **withheld** in `sync_outbox` (and skipped in snapshots / initial publish) unless **both**:
  1. Its `asset_id` has a remote `ORIGINAL` blob (`backend == "telegram"`), **and**
  2. Its own `blob_id` refers to a remote `BlobRef` (`backend == "telegram"`, never `local_*`).
- A `SyncEntity.THUMBNAIL_PACK` upsert is **withheld** until its pack blob (`blob_id`) is remote (`backend == "telegram"`). Missing `asset_id` references on a peer are tolerated per `telegram-first.md` § Operations ("Missing references are applied as-is") and take effect as soon as the corresponding `asset` ops arrive.
- **Self-healing for previously leaked `local_*` refs:** when the uploading device finishes uploading a local thumbnail and calls `replace_with_remote`, the updated `ThumbnailModel.blob_ref_id` emits a new `THUMBNAIL` upsert with a newer HLC, overwriting the stale `local_*` id on peers via LWW. On peers, `PhotoDetails` only considers thumbnails backed by a resolvable `BlobRefModel` or a `thumbnail_pack_entries` row.

## 3. Encrypted Thumbnail Packs (`.tpack`)

To avoid 1–2 MTProto round-trips per photo, micro-thumbnails are bundled into immutable, encrypted pack files stored in the vault `Files` channel.

### 3.1 Binary Container Format (`BTP1`)

Pure domain encoder/decoder in `bento_domain::thumbnail_pack` (no IO, no external libraries). All integers are unsigned big-endian.

```txt
Header (16 bytes):
  magic        4 B   = b"BTP1"
  version      u8    = 1
  flags        u8    = 0
  entry_count  u16   = N                (1 <= N <= 512)
  index_bytes  u32   = byte length of Index section
  reserved     u32   = 0

Index section (exactly index_bytes, N records sorted ascending by asset_id UTF-8):
  asset_id_len u8                       (1 <= len <= 64)
  asset_id     UTF-8 bytes              (asset_id_len bytes)
  width        u16                      (pixel width, 0 if unknown)
  height       u16                      (pixel height, 0 if unknown)
  format       u8                       (1 = image/webp, 2 = image/jpeg)
  reserved     u8    = 0
  offset       u32                      (offset from start of Payload section)
  length       u32                      (1 <= length <= 65536)

Payload section (starts at byte 16 + index_bytes):
  concatenated raw WebP/JPEG micro-thumbnail bytes
```

Properties and untrusted-input limits:
- **No outer compression:** WebP/JPEG payloads are already compressed; skipping zlib saves CPU on mobile.
- **Encryption:** encrypted as a single-part **Blob format v2** (`BNT2`) blob (`BlobKind.THUMBNAIL_PACK`, `asset_id = None`) in the vault `Files` channel, reusing `TelegramVaultBlobStore`, `key_epoch`, `cipher_header_sha256`, and plaintext `sha256` verification.
- **Validation limits (fail-closed with `IntegrityError("thumbnail_pack")`):**
  - `MAX_PACK_BYTES = 2 * 1024 * 1024` (2 MiB plaintext cap).
  - `MAX_PACK_ENTRIES = 512` (target **160–200** entries, ~550–800 KB).
  - `MAX_PACK_ENTRY_BYTES = 64 * 1024` (64 KiB per thumbnail).
  - Every `(offset, length)` must lie within the Payload section, have `length > 0`, and be non-overlapping; `asset_id` values must be unique and non-empty; `format` must be `1` or `2`.

### 3.2 Packing Policy (`pack_thumbnails` worker job)

- **Single new items (< 20 unpacked):** continue uploading individually via `remote_upload` (`priority=1`, albums of up to 10) so a single photo taken on a phone appears on desktop immediately with zero pack delay.
- **Bulk packing:** the worker schedules `pack_thumbnails` (CPU-safe, concurrency 1, runs after thumbnail generation) whenever:
  - ≥ **20** assets with local or cached micro-thumbnails are not yet in any active pack (immediate trigger during bulk backup, chunked in **newest-first `taken_local DESC`** batches of up to **200** entries or **1.5 MiB** raw payload; first batch during a cold backup may seal at **50** entries so the top screen appears on peers within seconds), **or**
  - ≥ **10** unpacked assets have waited ≥ **60 s** since the newest one was thumbnailed.
- **Legacy backfill:** existing unpacked JPEG thumbnails on a device that has them locally (or cached) can be transcoded to 256 px WebP Q=65 when building a pack, letting existing libraries adopt `.tpack` automatically without re-uploading originals.
- **Immutability & deletion:** packs are immutable. Deleting/trashing an asset removes its `asset` row; dead entries inside a pack are ignored. Optional compaction (repacking when > 50% of a pack's assets are purged) is deferred and non-blocking.

### 3.3 SQLite Schema (Migration `0013_thumbnail_packs`)

1. **`BlobKind.THUMBNAIL_PACK = "thumbnail_pack"`** added to `bento_domain::storage::BlobKind` (included in `UPLOADABLE_KINDS`).
2. **`thumbnail_packs`** (synced entity `thumbnail_pack`):
   - `id` (`String(64)`, PK, `tpack_<uuid4 hex>`)
   - `blob_ref_id` (`String(128)`, FK `blob_refs.id` ON DELETE SET NULL, nullable until remote blob arrives)
   - `min_taken_local` (`String(32)`, nullable)
   - `max_taken_local` (`String(32)`, nullable, indexed desc for newest-first lookup)
   - `entry_count` (`Integer`, not null)
   - `created_at` (`DateTime(timezone=True)`, not null)
   - `deleted_at` (`DateTime(timezone=True)`, nullable)
3. **`thumbnail_pack_entries`** (derived locally from `thumbnail_pack.asset_ids` on sync apply, and populated with byte ranges when the pack is created or first downloaded):
   - `pack_id` (`String(64)`, FK `thumbnail_packs.id` ON DELETE CASCADE, PK)
   - `asset_id` (`String(64)`, PK, indexed `ix_thumbnail_pack_entries_asset_id`)
   - `width` (`Integer`, nullable)
   - `height` (`Integer`, nullable)
   - `format` (`String(16)`, nullable: `"webp"` | `"jpeg"`)
   - `byte_offset` (`Integer`, nullable — `NULL` until the pack file is local and indexed)
   - `byte_length` (`Integer`, nullable)

### 3.4 Sync Entity: `thumbnail_pack`

Added to `SyncEntity` (`bento_domain::sync`) and `TRACKED_MODELS` (`bento_adapters::sync::mapping`):

| Entity | Key | Synced fields |
|---|---|---|
| `thumbnail_pack` | `pack_id` | `blob_id`, `asset_ids` (sorted list of asset ids), `min_taken_local`, `max_taken_local`, `entry_count`, `created_at`, `deleted_at` |

- Its `blob_id` references a synced `blob` op (`kind="thumbnail_pack"`, `asset_id=null`, single part in `Files`).
- Payload size: 200 asset ids ≈ 7.6 KB JSON (~3.5 KB zlib) — well within the 512 KiB batch target.
- Applying a `thumbnail_pack` op upserts `thumbnail_packs` and inserts missing `(pack_id, asset_id)` rows into `thumbnail_pack_entries` (leaving `byte_offset`/`byte_length` as `NULL` until downloaded).
- Purging a `thumbnail_pack` deletes the row (cascading to `thumbnail_pack_entries`) and removes the cached `.tpack` file.

### 3.5 Reading & Coalesced Download (`AssetContentService` / `ThumbnailPackReader`)

When resolving a micro-thumbnail (`size <= 256` or default) for `asset_id`:
1. Look up the newest non-deleted `thumbnail_pack_entries` row for `asset_id` whose pack has a resolvable `BlobRef` (remote or local).
2. **Cache hit** (`.tpack` exists in `cache_entries` and `byte_offset`/`byte_length` are populated):
   - Read exact slice `[16 + index_bytes + byte_offset, length)` from the single `.tpack` file on disk (`pread` / `seek+read` under `cache.lease(pack_blob_id)`). Latency < 0.5 ms; zero per-thumbnail files created on disk.
3. **Cache miss** (`.tpack` is remote):
   - Acquire the per-pack async lock (`pack_locks`, a `tokio::sync::Mutex` per `pack_id`). All concurrent HTTP requests for the 30–200 tiles in that pack **coalesce into 1 single Telegram download**.
   - Download & decrypt via `TelegramVaultBlobStore.download` on the fast thumbnail lane (verifying `cipher_header_sha256` and plaintext `sha256`), validate `BTP1` index, persist `(width, height, format, byte_offset, byte_length)` for all entries in one SQLite transaction, register the `.tpack` in `cache_entries` (never evicted by LRU, same as individual thumbnails), and serve every waiting request immediately.
4. **Fallback (unpacked asset):** if no active pack contains `asset_id` (or `size > 256` and a legacy larger thumbnail exists), fall back to `ThumbnailModel` → `BlobRefModel` as before.
5. **Proactive top-of-timeline prefetch:** right after initial bootstrap or when a new device opens with empty thumbnail cache, the worker may opportunistically download the **newest 1–2 `.tpack` files** (ordered by `max_taken_local DESC`, capped at 2 MiB total) so the top 200–400 photos render instantly when the user opens Photos.

## 4. HTTP Serving and Client Contract

### 4.1 `GET /api/assets/{asset_id}/thumbnail`

- Query parameters:
  - `size`: optional integer in `{256, 512, 1024}`. **Default when omitted: `256`** (micro-thumbnail). Never falls back to an arbitrary `latest_for_asset`.
  - `etag` / `v`: optional cache-busting query string ignored by the server (allows URL-keyed browser caching).
- Selection priority for `size == 256` (or omitted):
  1. Active `thumbnail_pack` entry for `asset_id` (if a newer individual `ThumbnailModel` does not supersede it).
  2. Smallest resolvable `ThumbnailModel` whose longer side ≥ 256 (else largest resolvable).
- Response headers (always set, whether `size` was passed explicitly or omitted):
  - `Content-Type`: sniffed from payload magic bytes (`image/webp`, `image/png`, or `image/jpeg`).
  - `ETag`: `"{source_id}"` (either `"{pack_id}:{asset_id}"` or `"{blob_ref.id}"`).
  - `Cache-Control`: `private, max-age=31536000, immutable`.
  - Honors `If-None-Match` → `304 Not Modified`.

### 4.2 `thumbnail_etag` and `thumbnail_url` on `AssetResponse`

- `PhotoDetails.details()` computes `thumbnail_etag` **only** from resolvable thumbnail sources (either an active `thumbnail_pack` whose `blob_ref` exists, or `ThumbnailModel` rows joined to an existing `BlobRefModel`). Assets whose only thumbnail rows point to missing `local_*` blobs return `thumbnail_etag = None`.
- `_asset_response` emits `thumbnail_url` with `?size=256` (e.g. `/api/assets/{id}/thumbnail?size=256&etag={thumbnail_etag}` when `thumbnail_etag` is present; `None` or omitted when no resolvable thumbnail exists yet).
- **Web/Desktop (`PhotoCard.tsx`):**
  - If `asset.thumbnail_etag == null` and `asset.thumbnail_url == null`, renders only the `ThumbHash` placeholder without issuing a 404 request.
  - Otherwise requests `assetThumbnailUrl(asset, 256)` (includes `size=256` and `etag`). When sync delivers a newly uploaded thumbnail or pack and invalidates the timeline query, `thumbnail_etag` changes → `src` changes → `PhotoCard` resets `loaded` and renders the thumbnail automatically.
  - Cancels off-screen thumbnail fetches cleanly (virtualized grid already unmounts off-screen rows; `loading="eager"` on mounted visible rows avoids browser lazy-load hesitation inside the virtualized viewport).
- **Android (`ImageLoading.kt`):**
  - Grid tiles request `ThumbnailSize.SMALL` (`size=256`).
  - Viewer shows the already-cached `256` micro-thumbnail for shared-element first-paint, then loads `/preview` (`1600 px` WebP) and `/content` (original) directly without a separate `1024` thumbnail request.

## 5. MTProto Download Scheduling & Activity Reporting

### 5.1 Two-lane download semaphore (`TransferLimits`)

Replaces the single shared `_downloads` semaphore with two independent lanes:
- **Heavy lane (`download_slot`):** `originals` and `previews`, concurrency = `telegram_parallel_transfers` (default `3`, max `4`).
- **Fast thumbnail lane (`thumbnail_slot`):** `thumbnails` and `thumbnail_packs`, concurrency = `min(max(telegram_parallel_transfers, 3), 4)` (default **3**).

A large video or original download never starves thumbnail fetches. Both lanes still obey `FLOOD_WAIT_X` backoffs.

### 5.2 Batched `get_messages` + `file_reference` cache (`MTProtoPartStore`)

For individual unpacked thumbnails (legacy libraries or fresh single items):
- `MTProtoPartStore` maintains an in-memory TTL cache of resolved `(channel_id, message_id) -> document` (TTL **30 min**, max 2,000 entries, invalidated immediately on `FileReferenceExpiredError` / `FileReferenceInvalidError`).
- Concurrent cache misses within a **25 ms** coalescing window (up to **100** `message_id`s per channel) are resolved with a **single** `client.get_messages(channel, ids=[...])` RPC instead of one RPC per thumbnail.

### 5.3 Activity counter separation (`TransferTracker` / `/api/activity`)

- `AssetContentService` only reports user-initiated content transfers (`BlobKind.ORIGINAL`, `BlobKind.PREVIEW`) to the primary `TransferTracker` surfaced in `GET /api/activity` (`downloads.active`).
- Background micro-thumbnail and `.tpack` downloads do **not** increment `"Downloading N files"` in the top/sidebar status indicator.

## 6. Backward Compatibility and Security Invariants

- **End-to-end encryption:** `.tpack` files are encrypted with Blob format v2 (`BNT2`) under the vault's current epoch; Telegram only sees opaque `.bpart` ciphertext.
- **No secret/PII leakage:** pack filenames are random session-derived `.bpart` names; no original filenames or paths appear in `BTP1` headers (only opaque `asset_id`s).
- **Zero forced migration:** legacy JPEG 256/512/1024 thumbnails continue to serve cleanly alongside new WebP micro-thumbnails and `.tpack` bundles.
- **Domain boundary compliance:** `bento_domain::thumbnail_pack` uses only the standard library and `bento_domain::errors`, so it stays inside the `bento-domain` crate's rules.

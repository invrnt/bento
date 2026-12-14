# Video playback copies

Status: built in 0.4.0. Related: [thumbnails and previews](thumbnails.md), [Telegram-first storage](telegram-first.md),
[Android runtime](android-runtime.md), [photo backup](../design/photo-backup.md).

## 1. Why

Telegram serves an account's downloads at about 1.1–1.3 MB/s (measured on 0.3.1 with read-ahead). A phone camera
video needs about 2.2 MB/s at 1080p and up to 10 MB/s in 4K, so a video watched for the first time on another device
stalls: a 29 s clip needed about 41 s before it could play through. Like Google Photos, Bento now plays a lighter copy
instead: a 720p H.264 MP4 at about 0.33 MB/s that starts in about a second and never stalls. The original is
untouched; downloads, "save", sharing and exports always use it.

## 2. The copy

| Property | Value (`bento_domain::playback::PLAYBACK_SPEC`) |
|---|---|
| Container | MP4, `moov` before `mdat` (fast start) |
| Video | H.264 (AVC), High or Main profile, 8-bit 4:2:0, SDR (HDR is tone-mapped; a host that cannot tone-map skips HDR) |
| Size | shorter side 720 px (never upscaled), even dimensions, display orientation kept (ffmpeg applies it to the pixels; Media3 keeps the track rotation, which players honour) |
| Frame rate | the source's, capped at 30 fps (slow-motion and 60 fps sources are reduced) |
| Video bitrate | about 2.5 Mbps average |
| Audio | AAC-LC; AAC sources up to 320 kbps pass through, anything else is encoded at 128 kbps stereo |
| Blob kind | `playback` (`BlobKind::Playback`), MIME `video/mp4`, file name `<stem>.playback.mp4` |

**Which videos get one** (`needs_playback_copy`): live videos of at least 1 s whose average rate is over 600 KB/s
(~4.8 Mbps). Lighter videos (including compressed 1080p lectures or screencasts) already stream without stalling on
Telegram and cannot shrink by 30 % at 2.5 Mbps. A finished copy is kept only when it is at most 70 % of the original
(`copy_is_worth_keeping`); otherwise the video is marked `skipped` (`not_smaller`).

## 3. Who makes it

A device makes a copy only from an original it can read **locally** (`PlaybackSourcePort`); it never downloads an
original to transcode it.

| Host | Source (`PlaybackSource`) | Transcoder (`VideoTranscoderPort`) |
|---|---|---|
| Android | the MediaStore item that was backed up: `backup_files.source_key` is the MediaStore id, so the source is `content://media/external/video/media/<id>` (checked with `MediaStoreSource.exists`); else the original's local blob | `MediaTools.transcode_video` bridge → Media3 Transformer with the hardware encoder |
| Desktop, CLI | the original's local blob or its cached copy (`BlobPathResolverPort`, no fetch) | `ffmpeg` from `PATH` when it has an H.264 encoder (`libx264`, else `h264_videotoolbox` on macOS, `h264_mf` on Windows); no encoder or an HDR source → `transcode_unsupported` |

Bridge (`bento-ffi/src/engine/bridges.rs`, Kotlin `MediaTools`):

```rust
/// → `{width,height,duration_ms,size_bytes}`. `source` is an absolute path or a `content://` URI. `spec` is the JSON
/// of `PlaybackSpec`. The call blocks until the file is written, fails, or `timeout_ms` passes (then it cancels).
/// Error code `transcode_unsupported` when this phone cannot make the copy.
fn transcode_video(&self, source: String, output: String, spec: String, timeout_ms: i64) -> Result<String, HostBridgeError>;
```

Timeout: `max(120 s, 3 × duration)`.

## 4. Jobs, conditions and state

- **Job** `video_playback` (`JobType::VideoPlayback`, payload `{"asset_id"}`, priority `Embedding`, Activity group
  *thumbnails*). It is queued after a video's media processing succeeds and by the **backfill**: when the worker starts
  and then at most every 30 min while it runs, `VideoPlaybackService::enqueue_backfill(50)` queues
  `PlaybackStateRepositoryPort::candidates`. The setting `video_playback_copies` (boolean, default on, env
  `BENTO_VIDEO_PLAYBACK_COPIES`) turns both off.
- **Job class** `transcode` (`JobClass::Transcode`): it runs only while charging, not hot (thermal moderate or
  worse), and not on low battery or battery saver. Desktop hosts report permissive conditions, so there it runs unless
  the desktop power state says the battery is low.
- **Upload**: a `remote_upload` with `kind = 'playback'` counts as `video_upload`, so it follows the video rules
  (Wi-Fi only, videos on mobile data, only while charging). It is a large blob: never batched with thumbnails.
- **State** (`playback_copies`, migration `0017_playback_copies`, device-local, not synced):
  `asset_id` (primary key, references `assets.id` on delete cascade), `state` (`ready | skipped | no_source |
  failed`), `reason` (a short code, never a path), `attempts`, `updated_at`. `failed` is retried until 3 attempts.
  A synced playback blob counts as `ready`; candidates skip any video that already has a playback blob.
- The copy is stored like a preview: local blob, `blob_refs` row with kind `playback`, manifest `BlobStored`,
  `remote_upload` scheduled; once uploaded the `blob` sync op carries it to the other devices.
- Cache: `playback` is evictable like `original`; its local copy goes once uploaded and it is re-fetched by ranges.

## 5. Serving and clients

- `GET`/`HEAD /api/assets/{asset_id}/playback`: the copy, with `Range`, the same headers as `/content`
  (`Cache-Control: private, no-store`, CSP, `nosniff`, inline disposition). It always streams by ranges (never the
  whole-file fetch `/content` does under 32 MiB) through the stream chunk cache. 404 `playback_unavailable` when the
  asset has no copy.
- `AssetResponse.playback_url`: `/api/assets/{id}/playback` when a playback blob exists, else `null`.
- Clients play `/content` when `locally_available` is true (the original is on this device), else `playback_url` when
  set, else `/content`. If the copy fails to load they fall back to `/content` once. There is no quality switch (as in
  Google Photos); "Download" always gives the original.
- Desktop viewer: neighbouring videos with a copy get their first 1 MiB requested ahead (`Range: bytes=0-1048575`)
  so arrowing onto them starts at once.
- Android viewer: `bento://asset/<id>/playback` resolves to the route above.

## 6. Compatibility

Devices on 0.3.x store a synced `playback` blob row but cannot parse its kind, so permanently deleting such a video
fails there until they update to 0.4.0; update every device. From 0.4.0 on, blob rows of a kind this version does not
know are skipped instead of failing.

## 7. Local blob store cleanup

0.1.x could leave the local copy of an original, preview or thumbnail in the local blob store after uploading it to
Telegram. `OrphanBlobSweeperPort::sweep` runs when the worker starts and then daily. It walks the local blob store
(`uploads/blobs/<kind>/<aa>/<bb>/<sha256>`, kinds original, preview, thumbnail, thumbnail_pack and playback only) and
deletes a file only when all of these hold:

- no local `blob_refs` row points to it (object key, id or same kind and SHA-256);
- no queued, running or retrying `remote_upload` job names it;
- no `cache_entries` row uses it (uploaded files registered as the blob cache stay under LRU eviction, §4);
- a Telegram `blob_refs` row of the same kind and SHA-256 exists and is not remotely deleted;
- its mtime is at least one hour old, checked again right before deleting.

Symlinks, temp files and names that are not 64 lowercase hex characters are never touched. It logs counts only.

The same sweep also clears the Telegram store's scratch directory (`cache/remote-blobs`): each upload or download
writes encrypted temporary files there (`blob-*`, `bento-crypto-*`, `batch-*` directories) and deletes them when it
ends, but a process killed mid-transfer (common on Android) leaves them behind. Entries untouched for six hours are
deleted; a resumed upload re-encrypts from its source and never reuses them. Other names are left alone.

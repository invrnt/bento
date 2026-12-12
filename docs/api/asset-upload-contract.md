# Asset Upload Contract

## Request

`POST /api/assets/upload`

Multipart fields:

- `file`: required.
- `folder_id`: optional.
- `mode`: optional, `drive` or `photos`; inferred from file kind when omitted.
- `file_mtime_ms`: optional, epoch milliseconds of the picked file.
- `source_kind`: optional, `upload` (default) or `share`; recorded as the asset source on this device.

### Local file (desktop)

`POST /api/assets/upload-local` with JSON `{"path": "<absolute path>", "folder_id"?, "space_id"?, "mode"?}`
uploads a file on this computer that the engine reads in place: it is copied, never moved or changed, and
`file_mtime` is taken from the file. The desktop app uses it for dropped or picked files the web view can't
read (Windows paths over 260 characters): the engine canonicalizes the path (`\\?\` on Windows), so long
paths open. A relative path, a folder, a missing file or a file inside Bento's data directory is
`validation_failed` with `details.reason`. The response is the same as `/assets/upload`.

## Success Response

```json
{
  "id": "asset-id",
  "kind": "image",
  "mode": "photos",
  "folder_id": "folder-id",
  "filename": "IMG_001.jpg",
  "mime_type": "image/jpeg",
  "size_bytes": 12345,
  "sha256": "...",
  "favorite": false,
  "processing_state": "thumbnail_pending",
  "created_at": "2026-01-01T00:00:00Z",
  "updated_at": "2026-01-01T00:00:00Z",
  "duplicate": false
}
```

The body is the full `AssetResponse` (`apps/engine/crates/bento-http/src/routes_common.rs`); optional fields such as
`thumbnail_url`, `width`, `height`, `remote_state` and `taken_local` are omitted above.

## Backend Requirements

- Save to temp path.
- Compute sha256 before permanent blob storage.
- Deduplicate.
- Store through selected blob store.
- Create `assets` and `blob_refs`.
- Enqueue thumbnail/OCR/embedding jobs as applicable.
- Return before background jobs complete.

## Duplicate Behavior

If the sha256 already exists and is not deleted, the existing asset is returned with HTTP `200`, `"duplicate": true`
and the header `X-Bento-Duplicate: true` (`false` otherwise), so uploads are idempotent. A trashed match is restored
instead. `409 duplicate_asset` exists only for internal callers that disallow duplicates; the HTTP route never does.

# Public links contract

A public link shows one photo, one video or an album to anyone who has the link, with no Bento and no Telegram account.
Everything is encrypted on the sender's device; the server (Pages Functions of `apps/site`, see [site.md](../dev/site.md#public-links))
only ever holds ciphertext, and the key travels in the URL fragment, which browsers never send to a server.

```
https://bentocloud.app/s/<id>#<key>        (English page: /en/s/<id>#<key>)
```

- `id`: 16 characters of `[0-9A-Za-z]`, chosen by the server (about 95 random bits).
- `key`: the 32-byte AES-256 key, base64url without padding (43 characters), chosen by the device for this link only.

## Envelope

The device uploads one envelope:

| Bytes | Content |
| --- | --- |
| 1 | Version, `0x01`. |
| 12 | Random AES-GCM nonce. |
| rest | AES-256-GCM ciphertext and 16-byte tag, additional data `bento/share/v1` (ASCII). |

The plaintext is `u32 big-endian header length | header | file bytes`. The header is UTF-8 JSON:

```json
{ "v": 1, "name": "IMG_2048.jpg", "type": "image/jpeg", "width": 1600, "height": 1067 }
```

`name` is shown as the page title and used as the download name; `type` must be one a browser shows
(`image/jpeg`, `image/png`, `image/webp`, `image/gif`, `image/avif`), otherwise the page only offers a download.
`width` and `height` are optional and only reserve the layout. Unknown fields are ignored.

## HTTP API

Base: `https://bentocloud.app/api/share/v1`. Bodies and errors are JSON (`{"code": "..."}`), every answer is
`Cache-Control: no-store`.

### `POST /links?ttl_days=1|7`

Body: the envelope, `Content-Type: application/octet-stream`, at most 20 MiB. `ttl_days` defaults to 7.

`201` → `{ "id", "delete_token", "expires_at", "size" }`. `delete_token` is 32 random bytes, base64url; the server keeps
only its SHA-256, so the device must store it to delete the link.

| Status | Code | When |
| --- | --- | --- |
| 400 | `invalid_ttl`, `invalid_envelope` | Another `ttl_days`, or a body that does not start with version 1 or is too short. |
| 413 | `too_large` | More than 20 MiB. |
| 415 | `unsupported_media_type` | Another content type. |
| 429 | `daily_limit` | More than 50 links or 250 MiB in one UTC day from one IP address (IPv6: its /64). `Retry-After` says when the day ends. |
| 503 | `unavailable` | The server is not set up or storage failed. Retry later. |
| 507 | `storage_full` | All live links together would pass 9 GiB, the ceiling that keeps the service inside the free tier. |

### `POST /links?ttl_days=1|7` with `Content-Type: application/json`

Opens a multi-part link (see [Multi-part links](#multi-part-links)). Body: `{"parts": [size, ...]}`, the exact size of
each envelope to come, 2 to 256 parts of at most 20 MiB each and 200 MiB together. The whole size counts against the
daily budget and the 9 GiB ceiling at once. `201` → `{ "id", "delete_token", "expires_at", "size", "parts" }`; errors as
above, plus `400 invalid_parts` and `413 too_large` (more than 200 MiB).

### `PUT /links/{id}/parts/{n}`

`Authorization: Bearer <delete_token>`, `Content-Type: application/octet-stream`, the envelope of part `n` (0-based).
`204`. `400 size_mismatch` (not the size announced) or `invalid_envelope`, `401`, `403`, `404 not_found` (no such link or
part), `410 expired`. Sending a part again replaces it.

### `GET /links/{id}`

`200`: the envelope as `application/octet-stream`, with `Bento-Expires-At: <RFC 3339>`; for a multi-part link, part 0
(the manifest) with `Bento-Parts: <count>`. `404 not_found` (never existed, deleted or cleaned), `404 pending` (a
multi-part link whose parts have not all arrived), `410 expired`, `410 removed` (hidden after reports),
`503 unavailable`.

### `GET /links/{id}/parts/{n}`

`200`: part `n` of a complete multi-part link, with the same headers and errors as above.

### `DELETE /links/{id}`

`Authorization: Bearer <delete_token>`. `204` when deleted or already gone; `401 unauthorized` without a well-formed
token; `403 forbidden` with the wrong one.

### `POST /links/{id}/report`

Same-origin only (the page at `/s/`), `{"reason": "illegal" | "abuse" | "privacy" | "spam"}`. `202`. Each reporter
(keyed hash of the IP address) counts once per link; at 3 reporters the link answers `410 removed` until a maintainer
reviews it.

## Multi-part links

A video or an album is sent as several envelopes (version 1, same key, a fresh nonce each), so no request passes
20 MiB and the browser can fetch an album item by item. Part 0 is the manifest: its header is

```json
{ "v": 2, "title": "Vacaciones", "items": [
  { "name": "IMG_1.jpg", "type": "image/jpeg", "width": 1600, "height": 1067, "size": 412345, "parts": [1] },
  { "name": "VID_2.mp4", "type": "video/mp4", "width": 1280, "height": 720, "size": 48211000,
    "duration_ms": 83000, "poster": 2, "parts": [3, 4, 5] }
] }
```

and its file bytes are empty. Each item's file is the concatenation of the file bytes of its `parts`, in order (chunks
of at most 16 MiB); `poster` is a part whose file is a JPEG still of a video. The header of the other parts is `{}`.
`title` is optional. The page shows one item on its own (a video, with its player) and several as a grid with a viewer.

Limits the engine keeps (the server only enforces the byte and part counts): at most 50 items; photos as the standard
preview (at most 1600 px); videos re-encoded to H.264 and AAC in MP4, at most 720p and 90 MiB.

## Lifetime

Links expire 1 or 7 days after creation. Each upload deletes up to 50 expired links (ciphertext, parts and rows), and a
lifecycle rule on the bucket deletes any object older than 8 days, so copies are gone even if nobody uploads; `GET`
answers `410 expired` in the meantime. Opening an expired link deletes nothing.

## Engine API

The engine makes and keeps the links; clients never see the key material except inside the returned `url`.

- `GET /api/public-links[?asset_id=][&album_id=]`: `{available, items}`. `available` is false when this engine cannot
  make links (no Telegram backend), and clients then hide the action. Items are the live links this device created,
  newest first; the delete token never leaves the engine. `asset_id` keeps a photo's or video's own links (not the
  albums it is in), `album_id` an album's links. Each item has `kind` (`photo`, `video` or `album`), `asset_id` (for an
  album its first item), `asset_ids` (an album's items, in order), `album_id`, `filename` (an album's title or first
  name), `quality`, `url`, `size_bytes`, `created_at` and `expires_at`.
- `POST /api/assets/{asset_id}/public-links` with `{quality: "standard"|"original", ttl_days: 1|7, lang: "es"|"en"}`:
  `201` and the link. For a photo, `standard` sends the preview (at most 1600 px) and `original` the file as backed up
  when its real type (sniffed from the bytes) is one a browser shows. For a video, `quality` is ignored: the engine
  sends its playback copy when it fits in 90 MiB, or re-encodes the original to 720p H.264 on this device at the rate
  that fits (a long video gets a lower rate; past about 20 minutes it no longer fits).
- `POST /api/public-links` with `{asset_ids: [...], title?, album_id?, ttl_days: 1|7, lang}`: `201` and one link for an
  album or a selection, at most 50 photos and videos and 200 MiB. Photos go in their standard size (the original when
  a small one has no preview yet); videos share what the photos leave, at most 90 MiB each. This can take minutes.
- Errors: `400 public_link_photos_only` (not a photo or video) / `public_link_original_unsupported` /
  `public_link_too_many_items` / `public_link_video_unsupported` (this device cannot re-encode it), `413
  public_link_too_large` / `public_link_video_too_long`, `429 public_link_daily_limit`, `507
  public_link_storage_full`, `503 public_link_unavailable`.
- `DELETE /api/public-links/{link_id}`: `204`; deletes the ciphertext (every part) on the server, then forgets the link.

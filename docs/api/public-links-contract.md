# Public links contract

A public link shows one photo to anyone who has the link, with no Bento and no Telegram account. The photo is
encrypted on the sender's device; the server (Pages Functions of `apps/site`, see [site.md](../dev/site.md#public-links))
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

### `GET /links/{id}`

`200`: the envelope as `application/octet-stream`, with `Bento-Expires-At: <RFC 3339>`. `404 not_found` (never existed,
deleted or cleaned), `410 expired`, `410 removed` (hidden after reports), `503 unavailable`.

### `DELETE /links/{id}`

`Authorization: Bearer <delete_token>`. `204` when deleted or already gone; `401 unauthorized` without a well-formed
token; `403 forbidden` with the wrong one.

### `POST /links/{id}/report`

Same-origin only (the page at `/s/`), `{"reason": "illegal" | "abuse" | "privacy" | "spam"}`. `202`. Each reporter
(keyed hash of the IP address) counts once per link; at 3 reporters the link answers `410 removed` until a maintainer
reviews it.

## Lifetime

Links expire 1 or 7 days after creation. Each upload deletes up to 50 expired links (ciphertext and rows), so storage
is cleaned without a scheduled job; `GET` answers `410 expired` in the meantime.

## Engine API

The engine makes and keeps the links; clients never see the key material except inside the returned `url`.

- `GET /api/public-links[?asset_id=]`: `{available, items}`. `available` is false when this engine cannot make
  links (no Telegram backend), and clients then hide the action. Items are the live links this device created, newest
  first; the delete token never leaves the engine.
- `POST /api/assets/{asset_id}/public-links` with `{quality: "standard"|"original", ttl_days: 1|7, lang: "es"|"en"}`:
  `201` and the link. `standard` sends the preview (at most 1600 px); `original` sends the file as backed up when its
  real type (sniffed from the bytes) is one a browser shows. Errors: `400 public_link_photos_only` /
  `public_link_original_unsupported`, `413 public_link_too_large`, `429 public_link_daily_limit`,
  `507 public_link_storage_full`, `503 public_link_unavailable`.
- `DELETE /api/public-links/{link_id}`: `204`; deletes the ciphertext on the server, then forgets the link.


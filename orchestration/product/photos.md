# Product: Photos

## Scope

Photos provides a Google Photos-like local experience for image and basic video assets.

## Required Behavior

- Timeline by date.
- Virtualized photo grid.
- Group by day/month.
- Open photo in lightbox.
- Open basic video viewer.
- Toggle favorite.
- Simple albums.
- Add/remove photos from albums.
- Upload photos.
- Show indexing state.
- Search within photos.
- Filters: Favoritos, Videos, Capturas, Movimiento, album, device (server-side, same grid).
- Recuerdos: one compact "Hace N años" card, dismissible, with an off switch.
- Edit date and time (single or selection), rotate (metadata-only).

## Domain Rules

- Photo timeline is ordered and grouped by local capture time (`taken_local`, the day the person lived), resolved by `resolve_capture_time`; see `execution/photo-backup-program.md` §4 and `api/photo-backup-contract.md`.
- Date edits and rotation never touch the original file; they sync as asset fields.
- Albums are metadata collections; assets can belong to multiple albums.
- Favorites are stored on assets.
- Videos are supported at basic preview/playback level; no deep video indexing in MVP.

## UI States

- Empty timeline.
- Thumbnail pending.
- OCR/embedding pending.
- Partial failure.
- Album empty.

## Ownership

User-visible behavior owner: photos-ui agent.

Supporting stages: domain-contracts, sqlite-data, ingestion-media, and hybrid-search provide backend contracts and APIs only.

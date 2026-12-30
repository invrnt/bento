# People Contract

Routes, stored data and sync of **People** (Personas): faces found in the personal library, grouped by person, named
and corrected by the person. Design and decisions: [`design/people.md`](../design/people.md). Code:
`bento-domain/src/people.rs` (records, labels, grouping), `bento-application/src/people.rs` (`PeopleService`),
`bento-adapters/src/people.rs` (SQLite store, `bento-faces` runner), `bento-http/src/routes_people.rs`. The code is the
source of truth when this page and the code disagree.

## Routes

Loopback-only and bearer-guarded like the rest of the API. Errors follow [`error-model.md`](error-model.md). Every
route works on the personal space only (People never looks at shared spaces).

| Method and path | Body | Answer |
|---|---|---|
| `GET /api/people?hidden=` | — | `{items: [Person], status: Status}`: named people (alphabetical), then unnamed groups of at least 3 faces (most faces first). `hidden=true` adds hidden ones |
| `GET /api/people/status` | — | `Status` |
| `PUT /api/people/status` | `{enabled: bool}` | `Status`. Off stops analysis on this device; nothing is deleted |
| `DELETE /api/people` | — | `{photos}`: every person, face and correction is deleted on every device (the photos whose faces were cleared are counted), and People is turned off on this device |
| `GET /api/people/{id}` | — | `Person`; a merged person answers the one it was merged into |
| `PATCH /api/people/{id}` | `{name?, hidden?}` | `Person`. `name` names a group (it becomes a person with a new `person_…` id: use the answer's id) or renames a person; `hidden` hides or shows it |
| `GET /api/people/{id}/photos?cursor=&limit=` | — | `{items: [AssetResponse], next_cursor}`, newest first; `limit` 1-200 (default 100) |
| `POST /api/people/{id}/merge` | `{into}` | `Person` (the result). Named + named: `id` is merged into `into` (undo with unmerge). Group + person: the group's faces become the person's. Two groups: one group |
| `POST /api/people/{id}/unmerge` | — | `Person`: the merged person comes back with the faces labelled as them |
| `POST /api/people/{id}/faces/remove` | `{faces: ["asset_id:idx", …]}` (≤ 500) | `Person`: "not this person". For a person the faces are labelled `is_not`; for an unnamed group each face is set apart on this device |
| `POST /api/people/{id}/faces/restore` | same | `Person`: undoes `faces/remove` |
| `GET /api/photos/{asset_id}/faces` | — | `{items: [{idx, box, small, person_id, name}]}`: the faces of one photo and the person or group each is in (`null` for small faces and singletons not shown) |

`Person`: `{id, name, named, hidden, face_count, photo_count, cover: {asset_id, idx, box} | null}`. `id` is a person id
(`person_<32 hex>`) or the id of an unnamed group (`grp_<16 hex>`). Group ids are stable while photos are added, but a
group id stops existing once it is named, merged or split; clients follow the id each answer returns.

`Status`: `{enabled, analyzer_available, photos, analyzed, faces}`: whether People is on here, whether the `faces`
addon is installed on this device, how many photos qualify, how many have been analyzed (here or by a peer) and how many
faces were found.

`box` is `[x, y, w, h]` in fractions of the photo's preview (the 1600 px preview; same proportions as the original).
Clients crop the face from the preview they already show (`/api/assets/{id}/preview`); there is no crop endpoint.

Errors: `404 person_not_found` for an unknown or emptied id; `400 validation_failed` for an empty name (names are
trimmed, whitespace collapsed, at most 120 characters); `422` for malformed bodies.

`GET /api/events` reports People changes (new faces, people, corrections, here or from a peer) under the `library`
topic.

## Which photos are analyzed

Live photos of the personal space with `mode = photos` and `kind = image` that have a preview. The analysis runs on
desktop only (Android never analyzes; it shows and corrects what desktop found) through the `faces` runtime addon
([`addons-contract.md`](addons-contract.md)), in batches of 16 photos (job type `faces`, smart-search lane, lowest
priority). A photo is done once it has an `asset_faces` row, written by local analysis or received from a peer, even with
zero faces.

## Stored data (migration `0022_people`)

| Table | Holds | Synced |
|---|---|---|
| `asset_faces(asset_id, model, record, face_count, updated_at)` | the photo's faces (`record` = the `faces` field below) | as `asset_index.faces` |
| `face_labels(asset_id, idx, person_id, verdict)` | corrections: `is` / `is_not` | as `asset_index.face_labels` |
| `people(id, name, hidden, merged_into, created_at, updated_at, deleted_at)` | named, hidden or merged people | entity `person` |
| `face_groups(asset_id, idx, group_id, quality, box)` | the latest grouping | no (recomputed on each device) |
| `people_meta(revision, grouped_revision, enabled)` | change counter (triggers) and this device's switch | no |

## Sync

- `asset_index.faces` (new field of an existing entity): `{"model": "yunet-2026may+sface-2021dec", "items": [{"box":
  [x, y, w, h], "lm": [[x, y] × 5], "score", "sharp", "small", "vec"}]}` with 4-decimal values; `vec` is the 128
  float32 values, little-endian, in base64 (the encoding of the search embeddings). At most 64 faces per photo.
- `asset_index.face_labels`: `[{"face": idx, "person": person_id, "verdict": "is" | "is_not"}]`, the whole list for the
  photo (last writer wins per photo).
- Entity `person` (personal space only; refused in shared spaces): `name`, `hidden`, `merged_into`, `created_at`,
  `deleted_at`.

Compatibility with 0.8.x peers, which fail a whole batch on an unknown entity: the flush planner sends `person`
operations in batches of their own (`NEW_IN_0_9`), and snapshots put them under `later_states` / `later_purged`, which
old peers ignore. From this release, operations and snapshot items of unknown entities are skipped instead of failing
the batch. Old peers drop the two new `asset_index` fields as unknown fields.

## Grouping

`bento_domain::people::group_faces`, the same pure function on every device, runs after any change (`revision` ≠
`grouped_revision`) when People is read and every 5 minutes in the worker. Faces join the group with the closest
average cosine distance when it is at most 0.45; groups merge at 0.50 (never two named people); `is` labels seed named
people and `is_not` labels are never crossed; faces under 48 px or with a detector score under 0.75 are `small` and not
grouped. Earlier assignments are kept, so groups only change where new faces or corrections arrive.

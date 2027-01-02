# People Contract

Routes, stored data and sync of **People** (Personas): faces found in the personal library, grouped by person, named
and corrected by the person. Design and decisions: [`design/people.md`](../design/people.md). Code:
`bento-domain/src/people.rs` (records, labels, grouping), `bento-application/src/people.rs` (`PeopleService`),
`bento-adapters/src/people.rs` (SQLite store, `bento-faces` runner), `bento-http/src/routes_people.rs`. The code is the
source of truth when this page and the code disagree.

**Pets** (cats and dogs, [`design/pets.md`](../design/pets.md)) use the same routes, tables and rules: a pet is a `Person`
whose `kind` is `cat` or `dog`, and an animal in a photo is a "face" whose `idx` is **1000 or more** (`1000 + n` is the
`n`-th item of the photo's `pets` field). Every route that takes `asset_id:idx` keys takes both.

## Routes

Loopback-only and bearer-guarded like the rest of the API. Errors follow [`error-model.md`](error-model.md). Every
route works on the personal space only (People never looks at shared spaces).

| Method and path | Body | Answer |
|---|---|---|
| `GET /api/people?hidden=` | — | `{items: [Person], status: Status}`: named people and pets (alphabetical), then unnamed ones (most faces first): groups of at least 3 faces, and pets in at least 4 photos of at least 3 days. `hidden=true` adds hidden ones |
| `GET /api/people/suggestions` | — | `{items: [Suggestion]}` (≤ 30, most photos first): unnamed groups that may be a named one. Pets only for now |
| `POST /api/people/suggestions/answer` | `{faces, same: person_id \| null, different: [person_id]}` | `204`. `same`: the faces are that person's (`is`). `different`: they are not any of those (`is_not`) |
| `POST /api/people/suggestions/undo` | `{faces, people: [person_id]}` | `204`: forgets what those faces were said to be about those people; faces that are in one of them leave it together, as one unnamed group |
| `GET /api/people/status` | — | `Status` |
| `PUT /api/people/status` | `{enabled: bool}` | `Status`. Off stops analysis on this device; nothing is deleted |
| `DELETE /api/people` | — | `{photos}`: every person, face and correction is deleted on every device (the photos whose faces were cleared are counted), and People is turned off on this device |
| `GET /api/people/{id}` | — | `Person`; a merged person answers the one it was merged into |
| `PATCH /api/people/{id}` | `{name?, hidden?}` | `Person`. `name` names a group (it becomes a person with a new `person_…` id: use the answer's id) or renames a person; `hidden` hides or shows it |
| `GET /api/people/{id}/photos?cursor=&limit=` | — | `{items: [AssetResponse], next_cursor}`, newest first; `limit` 1-200 (default 100) |
| `POST /api/people/{id}/merge` | `{into}` | `Person` (the result). Named + named: `id` is merged into `into` (undo with unmerge). Group + person: the group's faces become the person's. Two groups: one group. A person and a pet: `400 validation_failed` |
| `POST /api/people/{id}/unmerge` | — | `Person`: the merged person comes back with the faces labelled as them |
| `POST /api/people/{id}/faces/remove` | `{faces: ["asset_id:idx", …]}` (≤ 500) | `Person`: "not this person". For a person the faces are labelled `is_not`; for an unnamed group each face is set apart on this device |
| `POST /api/people/{id}/faces/restore` | same | `Person`: undoes `faces/remove` |
| `GET /api/photos/{asset_id}/faces` | — | `{items: [{idx, box, small, kind, person_id, name}]}`: the faces, then the pets, of one photo and the person or group each is in (`null` for small faces and for pets of a group that is not listed) |

`Person`: `{id, kind, name, named, hidden, face_count, photo_count, cover: {asset_id, idx, box} | null}`. `kind` is
`person`, `cat` or `dog`. `id` is a person id
(`person_<32 hex>`) or the id of an unnamed group (`grp_<16 hex>`). Group ids are stable while photos are added, but a
group id stops existing once it is named, merged or split; clients follow the id each answer returns.

`Status`: `{enabled, analyzer_available, photos, analyzed, faces}`: whether People is on here, whether the `faces`
addon is installed on this device, how many photos qualify, how many have been analyzed (here or by a peer) and how many
faces were found. For pets: `pets_available` (the `pets` addon is installed here), `pets_analyzed` (photos) and `pets`
(animals found).

`Suggestion`: `{id, kind, photo_count, samples: [{asset_id, idx, box}] (1-4), faces: ["asset_id:idx"] (≤ 500), candidates:
[Person] (1-2, closest first)}`. Clients answer with the `faces` they got.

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
zero faces. Pets are looked for afterwards, by the same job with the `pets` addon; a photo is done once it has an
`asset_pets` row.

## Stored data (migration `0022_people`)

| Table | Holds | Synced |
|---|---|---|
| `asset_faces(asset_id, model, record, face_count, updated_at)` | the photo's faces (`record` = the `faces` field below) | as `asset_index.faces` |
| `face_labels(asset_id, idx, person_id, verdict)` | corrections: `is` / `is_not` | as `asset_index.face_labels`, and the ones with `idx` ≥ 1000 as `asset_index.pet_labels` |
| `people(id, name, hidden, merged_into, created_at, updated_at, deleted_at)` | named, hidden or merged people | entity `person` |
| `face_groups(asset_id, idx, group_id, quality, box, kind)` | the latest grouping | no (recomputed on each device) |
| `asset_pets(asset_id, model, record, pet_count, updated_at)` (migration `0024_pets`) | the photo's cats and dogs (`record` = the `pets` field below) | as `asset_index.pets` |
| `people_meta(revision, grouped_revision, enabled)` | change counter (triggers) and this device's switch | no |

## Sync

- `asset_index.faces` (new field of an existing entity): `{"model": "yunet-2026may+sface-2021dec", "items": [{"box":
  [x, y, w, h], "lm": [[x, y] × 5], "score", "sharp", "small", "vec"}]}` with 4-decimal values; `vec` is the 128
  float32 values, little-endian, in base64 (the encoding of the search embeddings). At most 64 faces per photo.
- `asset_index.face_labels`: `[{"face": idx, "person": person_id, "verdict": "is" | "is_not"}]`, the whole list for the
  photo (last writer wins per photo).
- `asset_index.pets`: `{"model": "rfdetr-nano+avito-dinov2s", "items": [{"box": [x, y, w, h], "kind": "cat" | "dog",
  "score", "vec"}]}`; `vec` is 384 float32 values in the same encoding. At most 16 per photo, only those with a score of at
  least 0.6 and 64 px or more on the shorter side of the preview.
- `asset_index.pet_labels`: like `face_labels`, with `face` = the item's position in `pets` (without the 1000).
- Entity `person` (personal space only; refused in shared spaces): `name`, `hidden`, `merged_into`, `created_at`,
  `deleted_at`.

Compatibility with 0.8.x peers, which fail a whole batch on an unknown entity: the flush planner sends `person`
operations in batches of their own (`NEW_IN_0_9`), and snapshots put them under `later_states` / `later_purged`, which
old peers ignore. From this release, operations and snapshot items of unknown entities are skipped instead of failing
the batch. Old peers drop the two new `asset_index` fields as unknown fields.

Compatibility with 0.9 and 0.10 peers: they drop `pets` and `pet_labels` as unknown fields, and show a named pet nowhere
(a person without faces is not listed). When such a device updates, it reads again, once, the Sync batches posted since
pets exist, for these two fields only (`sync/passed.rs`), so a phone updated after the desktop gets its pets too. A snapshot says in
`index_fields` that its creator knew them (`["pets", "pet_labels"]`); a new device that starts from one without it reads
those batches as well.

## Grouping

`bento_domain::people::group_faces`, the same pure function on every device, runs after any change (`revision` ≠
`grouped_revision`) when People is read and every 5 minutes in the worker. Faces join the group with the closest
average cosine distance when it is at most 0.45; groups merge at 0.50 (never two named people); `is` labels seed named
people and `is_not` labels are never crossed; faces under 48 px or with a detector score under 0.75 are `small` and not
grouped. Earlier assignments are kept, so groups only change where new faces or corrections arrive. Pets use the
same function with the numbers of [`design/pets.md`](../design/pets.md).

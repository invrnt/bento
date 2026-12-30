# People

Design document for **Personas**: Bento finds the faces in your photos, groups them by person and lets you name,
merge and correct the groups. Everything runs on your devices. Model research and measurements:
[`research/face-models-2026.md`](../research/face-models-2026.md); prototype: `apps/engine/crates/bento-faces`.

## Decisions (maintainer, 2026-12-30)

- D1. Face recognition leaves the roadmap's "not planned" list. First release: desktop analyzes, Android shows the
  people the desktop found and can name and correct them; the phone never analyzes photos.
- D2. **On by default.** No activation step: it is local, and an opt-in would hurt the experience. Ajustes › Personas
  turns it off and deletes the data.
- D3. Models: YuNet (MIT) + SFace (Apache-2.0). buffalo_s (InsightFace, paid license) is the upgrade path if SFace
  proves insufficient; a model change is a re-analysis, not a migration (`model` on every stored face).
- D4. Precision before recall: two groups of the same person are acceptable, one group mixing two people is a bug.
- D5. Corrections are the product. Naming, merging, "not this person" and undo are one action each, and a correction
  is never undone by a later regrouping.

## Product contract

### Where it lives

- Desktop/web: Fotos gets a **Personas** view next to the timeline and albums. Android: Fotos › Personas.
- The people grid shows named people first (alphabetical), then unnamed groups by size. Each tile is a round face
  crop, the name (or "Añadir nombre") and the photo count. Groups with fewer than 3 faces are not shown (they are
  usually strangers in the background); they still exist and can be reached by naming a face in the viewer.
- A person's page: the name (editable inline), the photo grid (newest first, same grid as albums), and the actions
  **Unir con…**, **Ocultar**, **Elegir foto de portada** (later) and, in selection mode, **No es esta persona**.
- The photo viewer's info panel lists the people in the photo ("Personas: Ana, Luis, +1 sin nombre") with links.
- Search: `persona:Ana` and the person's name as a search chip (later, see §Later).

### Spanish copy (source of truth; English by dictionary)

| Key | es |
|---|---|
| `people.title` | Personas |
| `people.empty.analyzing` | Buscando caras en tus fotos · {done} de {total} |
| `people.empty.none` | Todavía no hay personas. Bento las encuentra en las fotos de este equipo. |
| `people.addName` | Añadir nombre |
| `people.photos` | {count} fotos |
| `people.merge` | Unir con… |
| `people.merge.confirm` | ¿Unir a {a} con {b}? Verás todas sus fotos juntas. |
| `people.notThisPerson` | No es {name} |
| `people.hide` | Ocultar |
| `people.hidden` | Personas ocultas |
| `people.undo` | Deshacer |
| `people.toast.merged` | Unidas |
| `people.toast.removed` | Quitadas {count} fotos de {name} |
| `settings.people.label` | Encontrar personas en mis fotos |
| `settings.people.body` | Bento agrupa las caras de tus fotos para que puedas buscar a cada persona. Se hace en este equipo; las caras y los nombres viajan cifrados entre tus equipos. |
| `settings.people.delete` | Borrar los datos de caras |
| `settings.people.delete.confirm` | Se borran las caras, los nombres y los grupos de todos tus equipos. Tus fotos no se tocan. |
| `settings.people.state.downloading` | Descargando el detector de caras… {done} de {total} |
| `settings.people.state.analyzing` | Revisando tus fotos · {done} de {total} |
| `settings.people.state.ready` | Listo |

Accessibility: tiles and actions are keyboard reachable buttons with the person's name (or "Persona sin nombre, {n}
fotos") as label; merge and delete are confirm dialogs that return focus; undo lives in the existing toast.

## Pipeline

1. **Eligibility** is the OCR rule ([`api/peer-indexing-contract.md`](../api/peer-indexing-contract.md)): this
   device's own photos (`origin = device`), or peer photos with a non-Telegram device source when `index_peer_assets`
   is on. Telegram inbox and imported chats are never analyzed. Images only (videos later, from the poster).
2. **Input is the preview** (1600 px, `BlobKind.PREVIEW`), never the original: bounded decode cost, and peers already
   have it. No preview yet → skip; the asset is queued again when its preview lands (the peer OCR trigger).
3. **The `faces` runtime addon** (`bento-faces`, ONNX Runtime + YuNet + SFace, about 60 MB) runs as one long-lived
   child process per engine (`bento-faces --serve`: one JSON request per line on stdin, one JSON answer per line on
   stdout), so the models load once. It is installed by the addon manager like `ocr`; with Personas on, desktop
   installs it in the background on first start. CPU-safe: 4 ONNX threads at most, the worker's concurrency 1,
   charging-and-cool rules of the heavy lane.
4. **Detection result** per face: box and five landmarks as fractions of the preview, detector score, a sharpness
   score, and the 128-d unit vector. Faces whose shorter side is under 48 px of the preview or whose score is under
   0.75 are kept as `small` (not grouped, not shown) so a later, better model can use them.
5. **Publish** the faces as the asset's `asset_index.faces` field (below). Other devices store them and never analyze
   that asset again: an asset is done when a `face_checks` row exists (device-local) or the field has a clock.
6. **Group** (domain, pure, deterministic; §Grouping) on every device, after a batch of new faces or a correction.

## Data

### Device-local tables (migration `00xx_people`)

- `asset_faces(asset_id, idx, model, box_json, landmarks_json, score, sharpness, small, vector BLOB)`, PK
  `(asset_id, idx)`, FK `assets` on delete cascade. Written from local analysis and from received `asset_index.faces`.
- `face_checks(asset_id PK, checked_at, model)`: analysis attempted on this device (even 0 faces).
- `face_groups(asset_id, idx, group_id)`: the latest grouping result; recomputed, never synced.

### Synced data

- `asset_index.faces` (new field of an existing entity, so 0.8.x peers drop it): `{"model":
  "yunet-2026may+sface-2021dec", "items": [{"box": [x, y, w, h], "lm": [[x, y] × 5], "score": 0.93, "sharp": 0.6,
  "small": false, "vec": "<base64 f32 × 128>"}]}`. About 700 bytes per face; capped like the other index fields.
- New entity **`person`** (table `people`, own space): `name`, `hidden`, `merged_into`, `cover` (`asset_id:idx`),
  `created_at`, `deleted_at`. Ids are entity ids (`per_…`).
- New entity **`face_label`** (table `face_labels`, key `asset_id:idx:person_id`): `verdict` (`is` | `is_not`),
  `created_at`, `removed`. These are the person's corrections; grouping obeys them on every device.

Compatibility: an unknown entity makes a 0.8.x peer skip the **whole** batch it is in. So (a) from this release
`SyncOperation::from_dict` skips ops of unknown entities instead of failing the batch, and (b) the flush planner never
mixes `person`/`face_label` ops with other entities in one batch: a 0.8.x peer then loses only the people batches,
which it could not use anyway. Snapshots built by this release include the new entities; a 0.8.x device joining from
such a snapshot fails the snapshot and retries after updating (devices install the current release when they join).

## Grouping

Pure function in `bento-domain::people`, the same code on desktop and Android, so devices with the same faces and
labels show the same groups.

1. Faces sorted by `(taken_at, asset_id, idx)`; `small` faces skipped.
2. **Named seeds:** each live person (after following `merged_into`) starts with the faces labelled `is` for it.
3. Each other face joins the group with the highest **average** cosine similarity to its members (`x · Σ / n`) when
   the distance `1 − sim` is at most **0.45**, and never a person it is labelled `is_not` for; otherwise it starts a
   new group.
4. **Merge pass:** unnamed groups merge with each other, or into a named person, when the average-linkage distance
   between them is at most **0.50**, closest pair first. Two named people never merge automatically.
5. Ids: a named group is its person id; an unnamed group is `grp_` + the first 16 hex digits of SHA-256 of its first
   face key, so it is stable while new photos arrive.

Measured with SFace on the research sets (pairwise precision / recall): LFW 0.999 / 0.947, cross-age 0.981 / 0.661,
cross-pose 0.982 / 0.435. The low recall on age and pose is accepted (D4): those faces form extra groups that a merge
fixes, and the merge sticks.

Actions and the data they write:

| Action | Writes |
|---|---|
| Name a group | `person` (new id, name) + `face_label is` for every face of the group |
| Rename | `person.name` |
| Merge A into B | `A.merged_into = B` (undo: clear it) |
| Not this person (photos) | `face_label is_not` for those faces (undo: `removed`) |
| This is X (viewer) | `face_label is` for X, and `removed` on other `is` labels of that face |
| Hide | `person.hidden` |
| Delete all data | purge every `person` and `face_label`, `faces = null` on every `asset_index` this device wrote, clear the local tables, turn the setting off on this device |

## API

Loopback like the rest; the contract goes in `api/people-contract.md` with the engine change. Sketch: `GET /api/people`,
`GET /api/people/{id}` (+ assets cursor), `PATCH /api/people/{id}` (`name`, `hidden`), `POST /api/people/{id}/merge`,
`POST /api/people/{id}/unmerge`, `POST /api/people/{id}/faces/reject`, `POST /api/people/{id}/faces/restore`, `POST
/api/people` (name a group or a face), `GET /api/assets/{id}/faces`, `GET /api/faces/{asset_id}/{idx}/crop?size=` (JPEG
crop of the preview, cached), `GET /api/people/status`, `DELETE /api/people/data`.

## Privacy

- Analysis and grouping run on the person's devices; images never leave them for analysis.
- Faces, names and corrections travel inside the end-to-end encrypted sync, like OCR text.
- The local database holds them as it holds OCR text and embeddings.
- Off switch and full delete in Ajustes › Personas. The privacy page lists face data next to OCR text.
- Telegram-sourced media is excluded, as for text recognition.

## Later

Suggestions ("¿Es la misma persona?") for near-threshold merges; search by person and combinations; choosing the
cover; videos; people in shared spaces (a shared space's members see only that space's people); buffalo_s.

## Test strategy

- Domain: grouping (labels win, `is_not` respected, merge pass, deterministic order and ids, stable ids when photos
  are added) with synthetic vectors.
- Adapters: migration, `faces` field round trip and size cap, capture and apply of `person`/`face_label`, the flush
  planner's isolation, unknown-entity skip.
- Application: eligibility (Telegram, peers, previews), checks, re-queue on preview arrival, delete-all.
- HTTP: every route with fakes; web and Android UI tests with fake data; real models only in the spike.
- Manual: the maintainer runs it on a real library (§How to try it in the PR).

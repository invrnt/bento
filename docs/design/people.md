# People

Design document for **Personas**: Bento finds the faces in your photos, groups them by person and lets you name,
merge and correct the groups. Everything runs on your devices. Model research and measurements:
[`research/face-models-2026.md`](../research/face-models-2026.md); prototype: `apps/engine/crates/bento-faces`.
Cats and dogs joined later ("Personas y mascotas"): [`pets.md`](pets.md).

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

- Desktop/web: Fotos gets a **Personas** view next to the timeline and albums. Android: Colecciones › Personas (personal
  library only, like on desktop).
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

1. **Eligibility:** live photos of the personal space (`mode = photos`, `kind = image`) with a preview. Shared spaces,
   videos and documents are left out (videos later, from the poster).
2. **Input is the preview** (1600 px), never the original: bounded decode cost, and peers already have it.
3. **The `faces` runtime addon** (`bento-faces`, ONNX Runtime + YuNet + SFace, about 60 MB) runs in batch mode: one
   child process per batch of 16 photos (`--batch`: one path per line in, one JSON line per photo out), so the models
   load once per batch. Installed by the addon manager like `ocr`; with People on, desktop installs it in the background
   the first time there are photos to analyze. CPU-safe: 4 ONNX threads at most, job type `faces` in the smart-search
   lane at the lowest priority, the worker's usual concurrency.
4. **Detection result** per face: box and five landmarks as fractions of the preview, detector score, sharpness and
   the 128-d unit vector. Faces whose shorter side is under 48 px of the preview or whose score is under 0.75 are kept
   as `small` (not grouped, not shown) so a later, better model can use them.
5. **Publish** the faces as the asset's `asset_index.faces` field. Other devices store them and never analyze that
   photo again: a photo is done once it has an `asset_faces` row, local or received, even with zero faces.
6. **Group** (domain, pure, deterministic; §Grouping) on every device when something changed, before People is read
   and every 5 minutes in the worker.

## Data

Tables, synced fields and the compatibility rules for 0.8.x peers are in
[`api/people-contract.md`](../api/people-contract.md). In short: faces travel as `asset_index.faces`, corrections as
`asset_index.face_labels` (the photo's whole list), and named, hidden or merged people as the new `person` entity of the
personal space. 0.8.x peers ignore the new fields, and `person` operations travel in batches and snapshot keys of their
own so an old peer loses only those. The grouping itself is never synced: every device computes it from the same
faces and labels.

## Grouping

Pure function in `bento-domain::people`, the same code on desktop and Android, so devices with the same faces and
labels show the same groups.

1. Faces in a fixed order; `small` faces skipped.
2. **Seeds:** each live person (after following `merged_into`) starts with the faces labelled `is` for it, and every
   other face keeps the group it had in the last grouping on this device (incremental: grouping 100 new photos does not
   reshuffle 10,000 old ones).
3. Each new face joins the group with the highest **average** cosine similarity to its members (`x · Σ / n`) when
   the distance `1 − sim` is at most **0.45**, and never a person it is labelled `is_not` for; otherwise it starts a
   new group.
4. **Merge pass:** unnamed groups merge with each other, or into a named person, when the average-linkage distance
   between them is at most **0.50**, closest pair first, only where a group changed. Two named people never merge
   automatically.
5. Ids: a named group is its person id; an unnamed group is `grp_` + the first 16 hex digits of SHA-256 of its first
   face key, so it is stable while new photos arrive; when two unnamed groups merge, the larger keeps its id.

Measured with SFace on the research sets (pairwise precision / recall): LFW 0.999 / 0.947, cross-age 0.981 / 0.661,
cross-pose 0.982 / 0.435. The low recall on age and pose is accepted (D4): those faces form extra groups that a merge
fixes, and the merge sticks.

Actions and the data they write:

| Action | Writes |
|---|---|
| Name a group | `person` (new id, name) + `face_label is` for every face of the group |
| Rename | `person.name` |
| Merge A into B | `A.merged_into = B` (undo: clear it) |
| Merge a group into a person | `face_label is` for the group's faces |
| Not this person | `face_label is_not` for those faces (undo: `is`); for an unnamed group, the faces are set apart on this device |
| Hide | `person.hidden` (a hidden group becomes an unnamed person to remember it) |
| Delete all data | purge every `person`, clear `faces` and `face_labels` on every photo (synced), clear the local tables, turn People off on this device |

## API

[`api/people-contract.md`](../api/people-contract.md): `GET/DELETE /api/people`, `GET/PUT /api/people/status`,
`GET/PATCH /api/people/{id}`, its photos, merge, unmerge, `faces/remove` and `faces/restore`, and
`GET /api/photos/{asset_id}/faces`. Clients crop faces from the preview they already show, using the face box.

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

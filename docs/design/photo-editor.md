# Photo editor

Status: shipped on web, desktop and Android, with the same model and the same endpoint.

Goal: mark up and tidy a photo without leaving Bento, the way Omarchy's screenshot editor (Omasnap) does it, and keep
the original safe. Typical jobs: point at something in a screenshot, number the steps of a how-to, hide a card number
or a face before sharing, straighten a sideways photo, crop to a square.

## Decisions

| # | Decision | Why |
| --- | --- | --- |
| E1 | **Save as a copy.** The edit is a new photo next to the original (same capture time, same space, same folder when the original was filed by hand). The original is never re-encoded, replaced or trashed. | Nothing is lost by mistake, no version machinery, and it stays clear of the phone-edit replacement flow (D4 in [photo backup](photo-backup.md), issue #347). |
| E2 | **Flattened on the device that edits.** The browser (or the phone) draws the result and uploads it like any other photo: encrypted, deduplicated, synced and indexed by the existing pipeline. | One storage path; the engine never needs a renderer, and no annotation format has to sync. |
| E3 | **Layers until saved.** Every annotation stays a movable, restylable layer with undo and redo while the editor is open. | Omasnap's main strength; mistakes cost one key. |
| E4 | **Source-based tools sample the photo, not the marks.** Redaction pixelates or blocks the original pixels under it. | A redaction must not leak what it covers through an annotation drawn first. |
| E5 | **No filters, retouching, faces or AI.** Light and colour adjustments may come later; anything that needs a GPU or a model stays out. | CPU-first principle; Bento is not a darkroom. |
| E6 | **The copy drops the original's metadata.** It carries no EXIF and no GPS; the capture time is copied in Bento's own fields. | Edited images are usually made to be shared. |

## Tools

Picked with one key, as in Omasnap. Colour with `1`–`7`, undo `Ctrl+Z`, redo `Ctrl+Shift+Z`, save `Ctrl+S`, copy the
result to the clipboard `Ctrl+C`, remove the selected layer `Delete`, leave `Esc`.

| Key | Tool | Notes |
| --- | --- | --- |
| `V` | Select and move | Click a layer to select it, drag to move it, drag an end to reshape a line, arrow, box or redaction. Double click a text to edit it. A colour or size picked while a layer is selected restyles it. |
| `C` | Crop and rotate | Crop with eight handles, free or 1:1, 4:3, 16:9 or the original ratio (turned to the photo's orientation); rotate 90° either way; flip. Layers turn with the photo. |
| `A` | Arrow | |
| `L` | Line | |
| `R` | Rectangle | Outline or filled, rounded corners. |
| `O` | Ellipse | Outline or filled. |
| `F` | Freehand | Smoothed. |
| `H` | Highlighter | Translucent, wide. |
| `T` | Text | Click to place, `Enter` to finish, `Shift+Enter` for a new line. Outlined in a contrasting colour so it reads on any photo. |
| `N` | Number | Numbered markers, counting up. |
| `X` | Redact | Solid block (default) or pixelate. |

Three thicknesses scale with the photo (a share of its longer side), so a thick arrow looks the same on a phone photo
and on a 4K screenshot.

## Flow

1. The viewer shows **Editar** (`E`) for photos, not videos.
2. The editor opens full screen on the media (always dark) scheme: a lacquer bar on top (Cancel, title, Undo, Redo,
   Copy, **Guardar copia** in ink), the photo in the middle, and floating lacquer bars at the bottom: the options of
   the current tool above the tools.
3. It loads the original when the browser can decode it (JPEG, PNG, WebP, AVIF, GIF) and the 1600 px preview
   otherwise (HEIC on desktop). When the original takes over 8 s or can't be fetched, it says so and offers to try again
   or to edit the preview. The viewer's rotation override is applied first, so the editor starts as the photo
   looks.
4. **Guardar copia** is enabled once something changed. PNG originals are saved as PNG (sharp text in screenshots),
   the rest as JPEG at quality 0.92, named `<name> (editada).<ext>`.
5. After saving, the viewer shows the copy, and a toast says "Copia guardada junto al original".
6. Leaving with changes asks "¿Salir sin guardar?"; the original never changes either way.

## API

`POST /api/photos/{asset_id}/edited-copy`, multipart `file` (PNG, JPEG or WebP; anything else is
`validation_failed`). The engine ingests it like an upload into the original's space (and folder, when the original is
`manual`), then copies the original's capture time to it (`PhotosUseCases::adopt_edited_copy`, a manifest
`AssetUpdated` with the `taken_*` fields; an `auto` copy then moves to its month folder). Returns the copy's
`AssetResponse`. Videos and missing or trashed originals are refused. Contract: [photo backup
contract](../api/photo-backup-contract.md).

## Code

- Model, pure and tested: `apps/web/src/features/photos/editor/editorModel.ts` (document, quarter turns, flip, crop,
  hit testing, history).
- Drawing and export: `editor/renderEdit.ts` (one renderer for the screen and the saved file).
- UI: `editor/PhotoEditor.tsx`, `editor/EditorCanvas.tsx`, `editor/EditorToolbar.tsx`; opened from
  `PhotoLightbox.tsx`.
- Android: the same model in Kotlin (`feature/viewer/.../editor/EditorModel.kt`, unit tested), drawing and export with
  `android.graphics` (`EditorRender.kt`) and the Compose screen (`PhotoEditorScreen.kt`), opened from the viewer's
  `Editar` button. It edits the original decoded at up to 3072 px on its longer side (the preview when the original
  can't be read); text is typed in a sheet; after saving it returns to the viewer and the snackbar confirms.

## Later

- Straighten by small angles, light and colour adjustments (CPU only).
- Copy the text of a region using the on-device text recognition Bento already has.

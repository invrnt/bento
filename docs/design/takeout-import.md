# Google Takeout Import

Design document for importing a Google Photos library exported with Google Takeout.

## Goal

Someone leaving Google Photos downloads their Takeout (one or more `takeout-*.zip` files, or the folder they extracted)
and gets the whole library into Bento in one step, with the right capture dates, locations, favorites and albums, without
duplicates, and without having to unzip anything. The import runs in the background, shows progress, survives a restart
and can be resumed.

Out of scope for the first version: Google Photos descriptions (Bento has no caption field yet), shared albums' comments
and likes, people/face names, pairing Live Photo stills with their video (both files are imported), and importing other
Takeout products (Drive, Mail).

## What a Takeout looks like

```txt
takeout-20261210T101010Z-001.zip
└─ Takeout/
   └─ Google Fotos/                      # localized: "Google Photos", "Google Fotos", "Google Foto", ...
      ├─ Photos from 2019/               # localized year folders: "Fotos de 2019", "Photos de 2019", ...
      │  ├─ IMG_20190704_101112.jpg
      │  ├─ IMG_20190704_101112.jpg.supplemental-metadata.json
      │  ├─ IMG_20190704_101112-editado.jpg            # edited copy, shares the original's JSON
      │  ├─ PXL_20190704_222222123.MP.jpg
      │  ├─ PXL_20190704_222222123.MP.jpg.supplemental-me.json   # sidecar names are cut at 51 chars
      │  ├─ IMG_0001(1).jpg
      │  └─ IMG_0001.jpg.supplemental-metadata(1).json # the "(n)" moves to the end of the JSON name
      ├─ Vacaciones en Cartagena/        # an album: has a metadata.json with "title"
      │  ├─ metadata.json
      │  └─ ...                          # album folders repeat files that are also in a year folder
      ├─ Trash/ | Papelera/              # skipped
      └─ Archive/ | Archivo/             # imported (archived in Google, still the person's photos)
```

A large library is split across many zips, and a media file and its JSON can land in different zips. Older exports name
the sidecar `<media>.json`; since 2024 it is `<media>.supplemental-metadata.json`, cut so the whole name is at most 51
characters (`.supplemental-metad.json`, `.supp.json`, `.json`, ...). Media names themselves are cut at 47 characters.

Sidecar JSON fields used: `title` (the original file name), `photoTakenTime.timestamp` (UTC epoch seconds, as a string),
`geoDataExif` then `geoData` (`latitude`, `longitude`; `0.0, 0.0` means none), `favorited` (bool), `trashed`, `archived`.

## Behavior

- **Sources**: one or more `.zip` paths and/or one extracted folder. The zips are read in place: each media file is
  streamed to a temporary file, ingested, and the temporary file removed. Nothing else is written next to the zips.
- **Matching** (pure domain function, table-driven tests): for each media file find its sidecar in the same directory,
  trying in order: exact `<name>.supplemental-metadata.json` and every truncation of it to 51 chars, `<name>.json`
  truncated, the `(n)` duplicate rule, the edited-copy rule (`-edited` and localized suffixes such as `-editado`,
  `-bearbeitet`, `-modifié`, `-modificato`, `-bewerkt`) which reuses the original's sidecar, then the `title` field of
  unmatched sidecars in that directory. Media with no sidecar is still imported with the file's own metadata.
- **Capture time**: the file's EXIF/video metadata wins (it carries the local time). Otherwise `photoTakenTime` is used
  (new capture source `sidecar`), which beats MediaStore, file name and mtime evidence.
- **Location**: the sidecar's location is used only when the file has no GPS of its own.
- **Favorites**: `favorited: true` marks the asset favorite (also when the file was already in Bento).
- **Albums**: every folder that is not a year folder, `Trash` or the root becomes a Bento album named after
  `metadata.json`'s `title` (falling back to the folder name). Albums are told apart by folder, so two Google albums
  with the same title (`Trip`, `Trip(1)`) stay two Bento albums. An album made by an earlier batch of the same import is
  reused. Files already in Bento are added to the album too.
- **Duplicates**: the same bytes in a year folder and an album folder, or already in Bento, are ingested once (sha256
  dedup); the summary counts them as "ya estaban en Bento", never as errors.
- **Trash**: items with `trashed: true` and the `Trash` folder are skipped.
- **Placement**: imported media goes to the photo layout (AUTO placement), with asset source kind `takeout`.
- **Progress and resume**: starting answers at once; the `takeout_import` job plans the import in the background
  (reusing the preview's plan when the zips did not change) and stores the plan (one row per media file) in SQLite,
  then ingests it in small batches and re-enqueues itself, so a restart continues where it stopped. If a source zip is
  missing (moved, external disk unplugged) the import waits as `source_missing` and can be resumed; if Bento's disk
  fills up it pauses (with the reason) instead of failing the remaining files. A file that keeps crashing the engine
  fails after three attempts. Failed files can be tried again ("Reintentar los archivos con error").

## Surfaces

- **Desktop/web**: Fotos › menu › "Importar desde Google Fotos" and Ajustes › Respaldo › "Importar desde Google Fotos".
  A dialog explains how to get a Takeout (link to takeout.google.com, choose only Google Fotos), lets the person pick
  the zips (multi-select) or a folder, shows the preview ("8.412 fotos · 1.203 videos · 24 álbumes · 312 favoritas"),
  and starts the import. Progress shows in the dialog and in Actividad; the dialog can be closed.
- **CLI**: `bento import takeout <path>...` prints the preview, imports, and shows progress; `--status [id]`,
  `--pause id`, `--resume id`, `--retry-failed id` and `--cancel id` act on an import already started.
- **Android**: Ajustes › Respaldo › "Importar desde Google Fotos" picks the zip files with the system picker (keeping a
  persisted read grant on each), shows the same preview and runs the same import; the engine reopens each zip by its
  `content://` URI through the host bridge, so the import resumes after the app was killed.

Contract: [`api/takeout-import-contract.md`](../api/takeout-import-contract.md).

# Product: Drive

## Scope

Drive is a logical file manager over local metadata and blobs.

## Required Behavior

- Create folder.
- List folder contents.
- Upload file to folder.
- Rename file.
- Rename folder.
- Move file.
- Move folder.
- Logical delete for files and folders.
- Download file.
- Show preview when available.
- Search within Drive.
- Breadcrumb navigation.
- Grid/list toggle.
- Folder and file cards.
- Drag-and-drop upload.
- Drag-and-drop move: drag files, folders or the selection onto a folder in the list, the folder tree or the breadcrumb path; undoable from the toast.
- Rectangle (marquee) selection: press on empty space in the grid or list and drag; Ctrl, Cmd or Shift adds to the
  current selection, Escape cancels, a plain click on empty space clears it. Auto-scrolls near the edges.
- Move dialog with a folder picker (keyboard navigable; the moved folders and their subfolders are not selectable).
- Context menu actions.

## Domain Rules

- Folder hierarchy is stored in SQLite, not Telegram.
- Deleted items set `deleted_at`; do not immediately purge blobs.
- Moves must prevent cycles.
- Folder list and item list support pagination when large.
- Drive search is a filtered global search scoped by folder or Drive mode.

## UI States

- Empty folder.
- Uploading.
- Indexing/thumbnail pending.
- Partial failure.
- Offline/local mode with no Telegram.

## Ownership

User-visible behavior maintainer: Drive UI.

Domain contracts, SQLite data, ingestion and media, and hybrid search provide backend contracts and APIs only.

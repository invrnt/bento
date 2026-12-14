# Drive explorer (web)

Drive as a file manager: a navigation pane with pinned folders, a toolbar with history and an editable path, sort and
filters, a details view, a details pane, a status bar, inline rename and a root "Acceso rápido". Keyboard rules:
[keyboard-shortcuts](keyboard-shortcuts.md). Context menus: [context-menus](context-menus.md).

## Layout

```
PageHeader: "Drive" · [Nueva carpeta] [Subir ▾]
DriveToolbar: ← → ↑ · PathBar · search [scope ▾] · Ordenar ▾ · Cuadrícula|Lista · Panel de detalles
┌ DriveNavPane ┐ ┌ DriveFilterChips ──────────────────────────────┐ ┌ DriveDetailsPane ┐
│ Fijadas      │ │ (root, no search) DriveQuickAccess              │ │ preview, metadata│
│ Recientes    │ │ SelectAllBar / DriveDetailsHeader               │ │ sync state,      │
│ Destacados   │ │ grid of DriveGridCard | rows of DriveDetailsRow │ │ actions          │
│ Carpetas     │ │                                                 │ │                  │
│  (FolderTree)│ └─────────────────────────────────────────────────┘ └──────────────────┘
└──────────────┘ DriveStatusBar: 24 elementos · 2 seleccionados (3,4 MB) · 1 cortado · densidad
```

`DriveBrowser.tsx` composes the panes and wires the Drive hooks: `useDriveListing` (folder, URL follow, sort, filters,
search scope), `useDriveSelection` (checkboxes with Shift ranges, Mod/Shift+click, marquee), `useDriveClipboard` (cut and paste),
`useDriveFocus` (keyboard focus in the virtualized views), `useInlineRename`, `useDriveMutations`,
`useDriveActionDialog` and `useDriveKeyboard`; `buildDriveHandlers` (`driveHandlers.ts`) turns them into the menus and
`EntryHandlers`. Explorer pieces live in `apps/web/src/features/drive/explorer/` and are presentational or own a narrow
hook. Entry building blocks (grid card, checkbox, state badge, `…` menu) are in `DriveEntryCards.tsx`; drag and drop in
`useEntryDragAndDrop.ts`; labels and keys in `driveBrowserModel.ts`.

## Backend

- Folders gain `pin_position: float | null` (migration `0016`; null = not pinned; ascending order). Reordering writes
  one row: the new position is the midpoint between neighbours (fractional indexing).
- Pins are per device for now (two-phase rollout). Phase 1, this release: receivers drop sync fields they do not know
  instead of rejecting the batch, and `pin_position` stays out of `SYNCED_FIELDS[FOLDER]`, so a pin-only change emits
  no op. Phase 2, once every supported release has phase 1: `pin_position` joins the synced folder fields (last
  writer wins, like `name`) and pins follow the account. See [telegram-first](../architecture/telegram-first.md).
- `PUT /api/drive/folders/{id}/pin` body `{ "position"?: number }` → `FolderResponse` (no position: after the last
  pinned). `DELETE /api/drive/folders/{id}/pin` → `FolderResponse` with `pin_position: null`. Deleted folders
  cannot be pinned (`folder_not_found`); trashing a folder keeps its position so a restore brings the pin back, but
  quick-access lists only live folders.
- `FolderResponse.pin_position` everywhere folders are returned. A pin belongs to its folder, so it lives in the
  folder's space (shared spaces: [contract](../api/shared-spaces-contract.md) § 3); it is never synced in phase 1.
- `GET /api/drive/quick-access?recent_limit=8&starred_limit=8&space=` (1–50 each; `space` like `/drive/items`) →
  `{ pinned: [{ folder, item_count }], recent: [AssetResponse], starred: [AssetResponse] }`. `pinned` by
  `pin_position`; `recent`: live `mode=drive` assets by `updated_at` desc; `starred`: live `mode=drive` assets with
  `favorite`, by `updated_at` desc. Assets carry the local states (`locally_available`, `offline_pinned`) like
  `/drive/items`.
- Existing and reused: `/drive/items` `sort`/`order` and `item_count`; `/drive/resolve?path=` for the path bar;
  `POST /photos/{id}/favorite` stars any asset.

## Web contracts

Types in `explorer/types.ts`: `DriveLayout` (`grid|list`), `DriveDensity` (`comfortable|compact`), `DriveSortState`,
`SearchScope` (`folder|everywhere`), `DriveFilters` (`kinds: FileTypeKind[]`, `modified`, `size`),
`emptyDriveFilters`, `defaultDriveSort`, `gridLayoutFor(density)`, `listRowHeightFor(density)`.
API client: `DriveApi.pinFolder`, `unpinFolder`, `quickAccess`, `resolvePath`, `listItems({ sort, order })`.
Test fakes: `src/test/drive/explorerApiFakes.ts`.

| File (`features/drive/explorer/`) | Exports and props |
| --- | --- |
| `useQuickAccess.ts` | `useQuickAccess(api, reloadKey): QuickAccessState` — `data`, `loading`, `error`, `refetch`, `isPinned(id)`, `pin(folder, beforeFolderId?)`, `unpin(id)`; optimistic, rolls back and rethrows on failure. |
| `DriveNavPane.tsx` | `DriveNavPane({ quickAccess, currentFolderId, onNavigate, onOpenAsset(asset), folderMenu(folder), tree })` — sections Fijadas (drop a dragged folder to pin, drag to reorder, right-click › Quitar de fijadas), Recientes, Destacados (collapsible, "Ver todo" not required), then `tree` under "Carpetas". `FolderTree` gains `embedded` (no own `<aside>` chrome). |
| `DriveToolbar.tsx`, `PathBar.tsx`, `useFolderHistory.ts` | `DriveToolbar({ breadcrumbs, renderCrumb?, history, canGoUp, onUp, onNavigate, resolvePath, pathEditRequest, search, sort, onSortChange, layout, onLayoutChange, detailsOpen, onDetailsToggle })`; `search = { query, onQueryChange, onSubmit, onClear, showing, scope, onScopeChange, inputRef }`. `PathBar`: segments navigate; clicking empty space (or `pathEditRequest` changing) turns it into a text field with the current path; Enter resolves (`resolvePath` → folder id or `null` for root, rejects when missing → inline error), Esc cancels. `useFolderHistory(currentFolderId, navigate)` → `{ canBack, canForward, back(), forward() }`; navigating through it does not add entries. |
| `driveFilters.ts`, `driveSort.ts`, `DriveFilterChips.tsx` | `applyDriveFilters(entries, filters, now?)`, `hasActiveFilters(filters)`, `sortDriveEntries(entries, sort)` (folders first; client side, for search results and optimistic lists). `DriveFilterChips({ filters, onChange })`: Tipo / Modificado / Tamaño menus, active filters as removable chips, "Limpiar". |
| `DriveDetailsHeader.tsx`, `DriveDetailsRow.tsx`, `SyncStateBadge.tsx` | `DriveDetailsHeader({ sort, onSortChange, allSelected, someSelected, onToggleAll, searchMode })`: sticky, sortable Nombre / Modificado / Tipo / Tamaño, plus Estado. `DriveDetailsRow(EntryCardProps & { density, renaming, onRenameSubmit(name), onRenameCancel })`: same behaviours as the old list row (context menu, drag, `data-entry-index`, click modifiers, cut dimming), folders show "8 elementos" instead of a size, hover actions (Compartir for files, Descargar for files, `…`). `SyncStateBadge({ asset, variant })`. |
| `DriveDetailsPane.tsx`, `DriveStatusBar.tsx` | `DriveDetailsPane({ entries, folderSummary, location, onClose, actions })` — nothing selected: the open folder's summary; one entry: preview, name, type, size, dates, dimensions, location, sync state, actions (Abrir, Compartir, Descargar, Destacar, Fijar for folders); several: count, total size, kinds. `DriveStatusBar({ total, selectedCount, selectedBytes, cutCount, hiddenByFilters, density, onDensityChange })`. |
| `InlineRename.tsx` | `InlineRename({ value, kind, label, onSubmit, onCancel })`: selects the name without its extension, Enter or blur submits, Esc cancels; `DriveGridCard` gains `renaming`, `onRenameSubmit`, `onRenameCancel`, `pinned`. |
| `DriveQuickAccess.tsx` | `DriveQuickAccess({ quickAccess, onOpenAsset, onNavigate, onUnpin, collapsed, onCollapsedChange })`: root only, not while searching. "Acceso rápido" (recent cards with why: modificado / subido, and location) and "Carpetas fijadas" cards with counts. |

i18n: one es/en pair per area, `i18n/{es,en}/drive{Nav,Toolbar,Filters,Table,Pane,Quick,Rename}.ts` (keys prefixed
`drive.nav.`, `drive.toolbar.`, `drive.filters.`, `drive.table.`, `drive.pane.`, `drive.quick.`, `drive.rename.`).

## Behaviour

- Preferences (layout, density, details pane, sort, quick-access collapsed) are per viewer in `localStorage`
  (`bento.drive.prefs`), read and written inside `try/catch`.
- Sorting the listing is server side (`/drive/items?sort=&order=`); search results are sorted client side.
- Global search (`/search?q=`) is `DriveBrowser` with the `globalSearch` prop: no nav pane, path bar, upload UI or details pane; a page header with the query and `DriveViewControls` (the grid/list toggle exported from `DriveToolbar.tsx`). Results keep the engine's relevance order (`DriveDetailsHeader` takes `sort: null`) until a column is sorted. Opening a folder or "Abrir ubicación" navigates to Drive.
  Filters apply to the loaded listing or results; the status bar says how many are hidden.
- Rename is inline (F2, menu, or the details pane); the dialog is gone. Errors show as a toast and keep the old name.
- Recent and starred files open their folder with the file focused and Quick Look open.
- Shortcuts added: Alt+← / Alt+→ (history, desktop host only: browsers already bind them and the URL follows),
  Mod+L (edit the path, desktop host only), Alt+P (details pane).

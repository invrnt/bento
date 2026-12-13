# Context menus (web)

Right-click menus across the web UI. Desktop pointer and keyboard only; touch keeps the `…` buttons.

## Building blocks

- `MenuItem` (`apps/web/src/components/Menu.tsx`): `id`, `label`, `icon?`, `onSelect?`, `disabled?`, `tone?`,
  `separatorBefore?`, `shortcut?` (display-only hint such as `F2`), `items?` (submenu).
- `ActionContextMenu` (`apps/web/src/components/ActionContextMenu.tsx`): wraps a surface;
  `items` may be a function evaluated only while the menu is open (it reads the latest selection); `heading?` adds a
  non-interactive title (e.g. "3 elementos seleccionados"); `onOpenChange?` lets the caller adjust the selection when
  the menu opens. The context-menu key and Shift+F10 open it next to the focused element.
- The `…` dropdown and the context menu of one surface are built from the same `MenuItem[]` builder. The dropdown
  cannot nest, so it lists a submenu's entries under a heading.
- Nested surfaces (an entry inside a folder background) work: the innermost trigger handles the event.

## Selection rule (Drive, Photos, Trash)

Right-clicking an item that is part of the current multi-selection acts on the whole selection, with a heading that
shows the count. Right-clicking an item outside the selection drops the selection (Drive, Photos; Trash selects that
item instead) and shows the single-item menu. The `…` button always shows the single-item menu.

Choosing an entry closes the menu without returning focus to the right-clicked item, so a dialog the entry opens keeps
focus; when nothing took focus it goes back to the item. The menu is non-modal for the same reason.

## Surfaces

| Surface                 | Entries                                                                                        |
| ----------------------- | ---------------------------------------------------------------------------------------------- |
| Drive entry             | Open (folders) or Quick look, Open in new tab†, Open file/folder location‡, Share, Download, Favorite (files), Pin to quick access (folders), Add to album ▸ (photos and videos), Copy name, Copy link†, Select, Rename (F2), Cut (Ctrl+X), Move, Delete (Supr) |
| Drive selection         | Download, Cut, Move, Delete, Clear selection (Esc)                                             |
| Drive empty space       | Paste here (after a cut), New folder, Upload files, Upload folder, Select all, Grid/List view, Refresh (not in search) |
| Drive tree / breadcrumb | Open, Open in new tab†, Pin / Unpin, New subfolder, Rename, Move, Copy link†, Delete (Root: Open, New folder) |
| Photo                   | Open, Share, Download, Favorite, Add to album ▸, Remove from album, Select, Delete              |
| Photo selection         | Favorite, Unfavorite, Add to album ▸, Delete, Clear selection                                  |
| Pinned folder (nav pane, root cards) | Open, folder entries, Unpin |
| Album card / album page | Open, Rename, Copy name, Delete album (photos stay)                                            |
| Trash entry / selection | Restore, Delete forever; list background: Empty trash                                          |
| Document                | Quick look, Open file location‡, Share, Download, Copy name (same as its `…` menu)             |

† Browser only: the desktop host denies `window.open`, and its URLs are not shareable.

‡ Search results only, when the search reports the result's folder (`folder_id`; null is Root). It opens that folder in
Drive and focuses and selects the entry, like a file manager's "Open file location". The Drive route remounts the
explorer per folder, so the entry to reveal travels in `history.state` (`features/drive/driveLocation.ts`); a result
already in the open folder only drops the search and the filters.
Android has the same entry on a long press of a Buscar result: Archivos opens on that folder (not the last one opened
from it) with the item selected and scrolled into view (`Route.Files(folderId, revealId)`).

Album rename and delete use `PATCH`/`DELETE /api/photos/albums/{id}` ([android-endpoints](../api/android-endpoints.md)).

Shortcut hints come from the shortcut catalog ([keyboard-shortcuts](keyboard-shortcuts.md)).

## i18n

Context-menu copy lives in `apps/web/src/i18n/{es,en}/menus{Drive,Photos,Albums,Lists}.ts`; a test keeps both
languages in parity.

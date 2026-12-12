# Keyboard shortcuts (web)

File-explorer and Google Drive conventions. Desktop keyboards only; nothing here replaces a visible control.

## Building blocks

- `apps/web/src/lib/shortcuts.ts`: `matchesShortcut(event, "Shift+F")`, `formatShortcut("Mod+A")` (Ctrl+A, or ⌘A on
  Apple), `shouldIgnoreShortcut(event)` (typing in a field, inside a dialog or menu, already handled),
  `isOverlayOpen()`, and `openShortcutsHelp()`.
- `apps/web/src/features/shortcuts/catalog.ts`: every shortcut with its keys and label, grouped. Handlers, menu hints
  (`MenuItem.shortcut`) and the help dialog all read it. `Mod` is Ctrl, or ⌘ on Apple platforms.
- `?` or `Mod+/` opens the help dialog (`features/shortcuts/KeyboardShortcutsDialog.tsx`), mounted once in `AppShell`.
  A keyboard button in the top bar opens it too.

## Rules

- Page shortcuts never fire while typing in a field, inside a dialog or open menu, or when another handler already
  called `preventDefault`.
- Single-letter keys without modifiers belong to type-ahead in Drive (jump to the next entry whose name starts with
  the typed text). Commands use Shift+letter (Google Drive style) or `Mod`.
- Browser and OS shortcuts stay untouched: no `Mod+N`, `Mod+Shift+N`, `Mod+T`, `Mod+W`, `Mod+R`, `Mod+F`, `Mod+1…9`.
  `Alt+←/→` and `Mod+L` act only in the desktop host, where no browser owns them.

## Drive

| Keys                         | Action                                                           |
| ---------------------------- | ---------------------------------------------------------------- |
| ↑ ↓ ← →, Home, End           | Move between entries (grid follows columns)                      |
| Shift+arrows, Shift+Home/End | Extend the selection from the anchor                             |
| Letters                      | Jump to the next entry whose name starts with what was typed     |
| Enter / Space                | Open (folder) or Quick Look (file) / Quick Look                  |
| Mod+Space, Mod+Click         | Toggle the focused or clicked entry in the selection             |
| Shift+Click                  | Select the range from the anchor                                 |
| Mod+A / Esc                  | Select all / clear selection (and a pending cut)                 |
| F2                           | Rename in place (Enter saves, Esc cancels)                       |
| Delete, Mod+Backspace        | Move the selection (or the focused entry) to the trash, undoable |
| Mod+X, then Mod+V            | Cut, then paste into the open folder (a move, undoable)          |
| Alt+↑, Backspace             | Parent folder                                                    |
| Alt+← / Alt+→                | Previous / next folder (desktop host; browsers already bind them)|
| Mod+L                        | Type a path in the path bar (desktop host)                       |
| Alt+P                        | Show or hide the details pane                                    |
| Shift+F / Shift+U / Shift+V  | New folder / upload files / grid or list                         |
| /                            | Focus the Drive search                                           |

## Photos and viewers

Photos keep their grid keys (arrows, Shift+arrows, Home/End, Enter, Space selects, Mod+A, Esc, Delete). The photo
viewer and Quick Look use ←/→, `I` (info, photo viewer) and Esc.

Videos in the photo viewer (`features/photos/viewer/VideoPlayer.tsx`) add player keys, listened on the whole viewer:

| Keys      | Action                          |
| --------- | ------------------------------- |
| Space / K | Play or pause                   |
| J / L     | Back or forward 5 seconds       |
| M         | Mute or unmute                  |
| F         | Full screen (double-click too)  |

They skip text fields, modified keys and dialogs opened above the viewer; Space keeps its native press on a focused
button or link. ←/→ and Esc stay with the viewer, except that a focused seek or volume slider keeps its own arrows
(the viewer does not page while one has focus).

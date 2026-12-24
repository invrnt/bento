import type { MessageKey } from "../../i18n/dictionary";

/**
 * Every keyboard shortcut Bento offers, grouped as the help dialog (`?`) shows them. Code that handles or hints a
 * shortcut reads its keys from here, so the dialog, the menu hints and the handlers cannot drift apart.
 * `keys` lists alternatives; the first one is the hint shown in menus.
 */
export type ShortcutDefinition = { keys: readonly string[]; label: MessageKey };

export const generalShortcuts = {
  search: { keys: ["Mod+K"], label: "shortcuts.general.search" },
  help: { keys: ["?", "Mod+/"], label: "shortcuts.general.help" },
  undo: { keys: ["Mod+Z"], label: "shortcuts.general.undo" },
  close: { keys: ["Escape"], label: "shortcuts.general.close" },
  /** Mi espacio first, then the shared ones; only while shared spaces are on, in the desktop app. */
  spaces: { keys: ["Mod+1", "Mod+2", "Mod+3", "Mod+4", "Mod+5"], label: "shortcuts.general.spaces" },
} as const satisfies Record<string, ShortcutDefinition>;

export const driveShortcuts = {
  move: { keys: ["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight"], label: "shortcuts.drive.move" },
  extend: { keys: ["Shift+ArrowUp", "Shift+ArrowDown"], label: "shortcuts.drive.extend" },
  firstLast: { keys: ["Home", "End"], label: "shortcuts.drive.firstLast" },
  jump: { keys: ["A…Z"], label: "shortcuts.drive.jump" },
  open: { keys: ["Enter"], label: "shortcuts.drive.open" },
  quickLook: { keys: ["Space"], label: "shortcuts.drive.quickLook" },
  toggle: { keys: ["Mod+Space", "Mod+Click"], label: "shortcuts.drive.toggle" },
  range: { keys: ["Shift+Click"], label: "shortcuts.drive.range" },
  selectAll: { keys: ["Mod+A"], label: "shortcuts.drive.selectAll" },
  clear: { keys: ["Escape"], label: "shortcuts.drive.clear" },
  rename: { keys: ["F2"], label: "shortcuts.drive.rename" },
  delete: { keys: ["Delete", "Mod+Backspace"], label: "shortcuts.drive.delete" },
  cut: { keys: ["Mod+X"], label: "shortcuts.drive.cut" },
  paste: { keys: ["Mod+V"], label: "shortcuts.drive.paste" },
  parent: { keys: ["Alt+ArrowUp", "Backspace"], label: "shortcuts.drive.parent" },
  back: { keys: ["Alt+ArrowLeft"], label: "shortcuts.drive.back" },
  forward: { keys: ["Alt+ArrowRight"], label: "shortcuts.drive.forward" },
  editPath: { keys: ["Mod+L"], label: "shortcuts.drive.editPath" },
  details: { keys: ["Alt+P"], label: "shortcuts.drive.details" },
  newFolder: { keys: ["Shift+F"], label: "shortcuts.drive.newFolder" },
  upload: { keys: ["Shift+U"], label: "shortcuts.drive.upload" },
  view: { keys: ["Shift+V"], label: "shortcuts.drive.view" },
  search: { keys: ["/"], label: "shortcuts.drive.search" },
} as const satisfies Record<string, ShortcutDefinition>;

export const photosShortcuts = {
  move: { keys: ["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight"], label: "shortcuts.photos.move" },
  extend: { keys: ["Shift+ArrowLeft", "Shift+ArrowRight"], label: "shortcuts.photos.extend" },
  firstLast: { keys: ["Home", "End"], label: "shortcuts.photos.firstLast" },
  open: { keys: ["Enter"], label: "shortcuts.photos.open" },
  toggle: { keys: ["Space"], label: "shortcuts.photos.toggle" },
  selectAll: { keys: ["Mod+A"], label: "shortcuts.photos.selectAll" },
  clear: { keys: ["Escape"], label: "shortcuts.photos.clear" },
  delete: { keys: ["Delete", "Backspace"], label: "shortcuts.photos.delete" },
} as const satisfies Record<string, ShortcutDefinition>;

export const viewerShortcuts = {
  previousNext: { keys: ["ArrowLeft", "ArrowRight"], label: "shortcuts.viewer.previousNext" },
  info: { keys: ["I"], label: "shortcuts.viewer.info" },
  close: { keys: ["Escape"], label: "shortcuts.viewer.close" },
  playPause: { keys: ["Space", "K"], label: "shortcuts.viewer.playPause" },
  seek: { keys: ["J", "L"], label: "shortcuts.viewer.seek" },
  mute: { keys: ["M"], label: "shortcuts.viewer.mute" },
  fullscreen: { keys: ["F"], label: "shortcuts.viewer.fullscreen" },
} as const satisfies Record<string, ShortcutDefinition>;

export const shortcutGroups = [
  { id: "general", shortcuts: generalShortcuts, title: "shortcuts.group.general" },
  { id: "drive", shortcuts: driveShortcuts, title: "shortcuts.group.drive" },
  { id: "photos", shortcuts: photosShortcuts, title: "shortcuts.group.photos" },
  { id: "viewer", shortcuts: viewerShortcuts, title: "shortcuts.group.viewer" },
] as const satisfies readonly {
  id: string;
  shortcuts: Record<string, ShortcutDefinition>;
  title: MessageKey;
}[];

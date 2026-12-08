import type { esMenusLists } from "../es/menusLists";

// English context-menu copy for lists. Keep parity with ../es/menusLists.ts.
export const enMenusLists: Record<keyof typeof esMenusLists, string> = {
  "documents.copyName": "Copy name",
  "documents.toast.copyFailed": "Couldn't copy the name",
  "documents.toast.nameCopied": "Name copied",
};

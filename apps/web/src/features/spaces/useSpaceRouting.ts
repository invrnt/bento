import { useCallback, useEffect, useRef, useState } from "react";
import { onApiError } from "../../api/client";
import { desktopBridge } from "../../api/settingsDesktop";
import type { Space } from "../../api/spaces";
import { personalSpaceId } from "../../api/spaces";
import { showToast } from "../../components/Toast";
import { t } from "../../i18n/dictionary";
import { navigateToSpace } from "../../lib/navigation";
import { isOverlayOpen, matchesShortcut, shouldIgnoreShortcut } from "../../lib/shortcuts";
import { currentSpaceId, isDevicePath, rememberSpaceId, switchSpaceHref } from "../../lib/spacePath";
import { errorCode } from "../onboarding/apiErrors";
import { generalShortcuts } from "../shortcuts/catalog";
import type { SpaceStanding, SpacesData } from "./spaceModel";
import { endedText, mountedSpaces, spaceStanding } from "./spaceModel";
import type { SpacesStore } from "./spacesStore";
import { spacesStore, useSpaces } from "./spacesStore";

export type SpaceRouting = {
  data: SpacesData | null;
  failed: boolean;
  /** An action of the space on screen was refused because its keys are not here yet. */
  notReady: boolean;
  refresh: () => Promise<void>;
  retryNotReady: () => Promise<void>;
  /** The shared space on screen; null in Mi espacio. */
  shared: Space | null;
  /** The URL's space, or on a page of the device the last one that was on screen. */
  spaceId: string;
  standing: SpaceStanding;
  switchTo: (spaceId: string) => void;
};

/**
 * Keeps the URL, the remembered space and `GET /spaces` in agreement: which space is on screen, leaving one that is
 * not on this device any more, and Ctrl/⌘ 1…5 in the desktop app (in a browser those keys change tabs).
 */
export function useSpaceRouting({
  onReplaced,
  pathname,
  search,
  store = spacesStore,
}: {
  /** The URL was replaced: read it again. */
  onReplaced: () => void;
  pathname: string;
  search: string;
  store?: SpacesStore;
}): SpaceRouting {
  const { data, failed, refresh } = useSpaces(store);
  const [notReadyId, setNotReadyId] = useState<string | null>(null);
  const devicePage = isDevicePath(pathname);
  const spaceId = currentSpaceId(pathname);
  const standing = spaceStanding(spaceId, data, failed);
  const ready = standing.kind === "ready";
  const goneId = standing.kind === "gone" ? spaceId : null;

  useEffect(() => {
    if (ready && !devicePage) rememberSpaceId(spaceId);
  }, [devicePage, ready, spaceId]);

  const onReplacedRef = useRef(onReplaced);
  onReplacedRef.current = onReplaced;
  useEffect(() => {
    if (goneId === null) return;
    let active = true;
    // The list may be older than the link that brought the person here: ask once more before leaving.
    void refresh().then(() => {
      const latest = spaceStanding(goneId, store.getSnapshot().data, false);
      if (!active || latest.kind !== "gone") return;
      rememberSpaceId(personalSpaceId);
      if (!devicePage) {
        window.history.replaceState({}, "", "/photos");
        if (!latest.silent) showToast({ message: latest.space ? endedText(latest.space) : t("spaces.notHere") });
      }
      onReplacedRef.current();
    });
    return () => {
      active = false;
    };
  }, [devicePage, goneId, refresh, store]);

  useEffect(
    () =>
      onApiError((error, askedSpaceId) => {
        const code = errorCode(error);
        if (code === "space_not_found") void refresh();
        else if (code === "space_not_ready" && askedSpaceId) setNotReadyId(askedSpaceId);
      }),
    [refresh],
  );

  const switchTo = useCallback(
    (nextId: string) => {
      if (nextId === spaceId && !devicePage) return;
      navigateToSpace(nextId, switchSpaceHref(pathname, search, nextId));
    },
    [devicePage, pathname, search, spaceId],
  );

  useEffect(() => {
    if (!data?.enabled || desktopBridge() === null) return;
    const spaces = mountedSpaces(data);
    function onKeyDown(event: KeyboardEvent) {
      if (shouldIgnoreShortcut(event) || isOverlayOpen()) return;
      const target = spaces[generalShortcuts.spaces.keys.findIndex((key) => matchesShortcut(event, key))];
      if (!target) return;
      event.preventDefault();
      switchTo(target.id);
    }
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [data, switchTo]);

  return {
    data,
    failed,
    notReady: notReadyId === spaceId,
    refresh,
    retryNotReady: async () => {
      await refresh();
      setNotReadyId(null);
    },
    shared: standing.kind === "ready" && standing.space?.kind === "shared" ? standing.space : null,
    spaceId,
    standing,
    switchTo,
  };
}

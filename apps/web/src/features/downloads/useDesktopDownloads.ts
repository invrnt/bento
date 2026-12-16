import { useEffect, useState } from "react";

import { type DownloadEntry, desktopDownloads } from "./assetDownloads";

/** The desktop host's download list, live; always empty in a browser. */
export function useDesktopDownloads(): DownloadEntry[] {
  const [entries, setEntries] = useState<DownloadEntry[]>([]);

  useEffect(() => {
    const downloads = desktopDownloads();
    if (!downloads) return;
    let active = true;
    const unsubscribe = downloads.onChanged((next) => {
      if (active && Array.isArray(next)) setEntries(next);
    });
    void downloads
      .list()
      .then((next) => {
        if (active && Array.isArray(next)) setEntries(next);
      })
      .catch(() => undefined);
    return () => {
      active = false;
      unsubscribe();
    };
  }, []);

  return entries;
}

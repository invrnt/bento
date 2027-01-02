import { useEffect, useState } from "react";
import type { ApiClient } from "../../api/client";
import type { PublicLinks } from "../../api/publicLinks";
import { listPublicLinks } from "../../api/publicLinks";

export type ListPublicLinks = (assetId?: string, client?: ApiClient, albumId?: string) => Promise<PublicLinks>;

let availability: Promise<boolean> | null = null;

/** Whether this engine can create public links (Telegram backend); asked once per session. */
export function usePublicLinksAvailable(list: ListPublicLinks = listPublicLinks): boolean {
  const [available, setAvailable] = useState(false);
  useEffect(() => {
    let live = true;
    availability ??= list()
      .then((links) => links.available)
      .catch(() => {
        availability = null;
        return false;
      });
    void availability.then((value) => {
      if (live) setAvailable(value);
    });
    return () => {
      live = false;
    };
  }, [list]);
  return available;
}

/** Test hook: forget the cached answer. */
export function resetPublicLinksAvailability(): void {
  availability = null;
}

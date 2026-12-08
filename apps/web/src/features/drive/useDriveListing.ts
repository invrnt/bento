import { useMemo, useState } from "react";

import type { DriveApi, DriveBreadcrumb, DriveItemsResponse, DriveSearchResponse } from "../../api/drive";
import { normalizeBreadcrumbs } from "./driveBrowserModel";
import type { DriveEntry } from "./driveModel";
import { entryFromItem, entryFromSearchItem } from "./driveModel";
import type { AsyncState } from "./useDriveQueries";
import { useDriveItems, useDriveSearch } from "./useDriveQueries";

export type DriveListing = {
  breadcrumbs: DriveBreadcrumb[];
  /** Re-runs the listing through the reload key only (a refetch would read the folder of this render). */
  bumpReloadKey: () => void;
  canSubmitSearch: boolean;
  /** Empties the search box and the submitted query. */
  clearSearch: () => void;
  folderId: string | null;
  itemsState: AsyncState<DriveItemsResponse>;
  /** Opens a folder, drops the search and tells `onNavigate`. */
  navigate: (folderId: string | null) => void;
  query: string;
  reload: () => Promise<void>;
  reloadKey: number;
  searchState: AsyncState<DriveSearchResponse>;
  setQuery: (query: string) => void;
  showingSearch: boolean;
  /** Runs the search box text as the submitted query. */
  submitSearch: () => void;
  /** The search results while a search is shown, else the folder listing. */
  visibleEntries: DriveEntry[];
};

/** The open folder, its listing and breadcrumbs, and the search over it. */
export function useDriveListing(
  api: DriveApi,
  initialFolderId: string | null,
  onNavigate?: (folderId: string | null) => void,
): DriveListing {
  const [folderId, setFolderId] = useState<string | null>(initialFolderId);
  const [reloadKey, setReloadKey] = useState(0);
  const [query, setQuery] = useState("");
  const [submittedQuery, setSubmittedQuery] = useState("");

  const itemsState = useDriveItems(api, folderId, reloadKey);
  const searchState = useDriveSearch(api, folderId, submittedQuery, reloadKey);
  const entries = useMemo(() => (itemsState.data?.items ?? []).map(entryFromItem), [itemsState.data]);
  const searchEntries = useMemo(() => (searchState.data?.items ?? []).map(entryFromSearchItem), [searchState.data]);
  const showingSearch = submittedQuery.trim().length > 0;
  const breadcrumbs = useMemo(
    () => normalizeBreadcrumbs(itemsState.data?.breadcrumbs, folderId),
    [folderId, itemsState.data?.breadcrumbs],
  );

  function navigate(nextFolderId: string | null) {
    setFolderId(nextFolderId);
    setSubmittedQuery("");
    setQuery("");
    onNavigate?.(nextFolderId);
  }

  async function reload() {
    setReloadKey((current) => current + 1);
    await itemsState.refetch();
    if (submittedQuery) {
      await searchState.refetch();
    }
  }

  return {
    breadcrumbs,
    bumpReloadKey: () => setReloadKey((current) => current + 1),
    canSubmitSearch: query.trim().length > 0 && query.trim() !== submittedQuery.trim(),
    clearSearch: () => {
      setQuery("");
      setSubmittedQuery("");
    },
    folderId,
    itemsState,
    navigate,
    query,
    reload,
    reloadKey,
    searchState,
    setQuery,
    showingSearch,
    submitSearch: () => setSubmittedQuery(query),
    visibleEntries: showingSearch ? searchEntries : entries,
  };
}

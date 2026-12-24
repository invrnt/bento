import { useEffect, useMemo, useRef, useState } from "react";

import type { DriveApi, DriveBreadcrumb, DriveItemsResponse, DriveSearchResponse } from "../../api/drive";
import { normalizeBreadcrumbs } from "./driveBrowserModel";
import type { DriveEntry } from "./driveModel";
import { entriesFromSearchItems, entryFromItem } from "./driveModel";
import { applyDriveFilters } from "./explorer/driveFilters";
import { sortDriveEntries } from "./explorer/driveSort";
import type { DriveFilters, DriveSortState, SearchScope } from "./explorer/types";
import { emptyDriveFilters } from "./explorer/types";
import type { AsyncState } from "./useDriveQueries";
import { useDriveItems, useDriveSearch } from "./useDriveQueries";

export type UseDriveListingOptions = {
  api: DriveApi;
  /**
   * The results page of the app's search box: the listing is what this query finds in all of Drive, and no folder is
   * listed. Undefined in the explorer.
   */
  globalSearch?: string;
  initialFolderId: string | null;
  /** "Todos mis espacios" on the results page: names the space of each result. Undefined searches one space. */
  allSpacesLabel?: (spaceId: string) => string;
  /** Another folder is shown (navigation or the URL changed): drop what belonged to the old one. */
  onFolderShown?: () => void;
  onNavigate?: (folderId: string | null, revealKey?: string) => void;
  /** The folder listing's sort (a preference); results keep their relevance order unless sorted while shown. */
  sort: DriveSortState;
};

export type DriveListing = {
  /** The sort the listing shows: the search's own while results are showing and one was chosen. */
  activeSort: DriveSortState;
  breadcrumbs: DriveBreadcrumb[];
  /** Re-runs the listing through the reload key only (a refetch would read the folder of this render). */
  bumpReloadKey: () => void;
  /** Empties the search box and the submitted query. */
  clearSearch: () => void;
  /** The open folder's entries, unfiltered (the details pane's folder summary). */
  entries: DriveEntry[];
  filters: DriveFilters;
  folderId: string | null;
  /** Listed entries the filters hide. */
  hiddenByFilters: number;
  itemsState: AsyncState<DriveItemsResponse>;
  /** The search results while a search is shown, else the folder listing; before the filters. */
  listedEntries: DriveEntry[];
  /** Opens a folder, drops the search and filters, and tells `onNavigate` (with the entry to reveal there, if any). */
  navigate: (folderId: string | null, revealKey?: string) => void;
  query: string;
  reload: () => Promise<void>;
  reloadKey: number;
  searchScope: SearchScope;
  /** A sort was chosen for the results on screen; otherwise they keep their relevance order. */
  searchSorted: boolean;
  searchState: AsyncState<DriveSearchResponse>;
  setFilters: (filters: DriveFilters) => void;
  setQuery: (query: string) => void;
  setSearchScope: (scope: SearchScope) => void;
  /** Sorts the results while a search is showing (a session choice, not the folder preference). */
  setSearchSort: (sort: DriveSortState) => void;
  showingSearch: boolean;
  /** Runs the search box text as the submitted query. */
  submitSearch: () => void;
  /** `listedEntries` after the filters: what the grid or details view shows. */
  visibleEntries: DriveEntry[];
};

/** The open folder, its sorted and filtered listing and breadcrumbs, and the search over it or over all of Drive. */
export function useDriveListing({
  allSpacesLabel,
  api,
  globalSearch,
  initialFolderId,
  onFolderShown,
  onNavigate,
  sort,
}: UseDriveListingOptions): DriveListing {
  const [folderId, setFolderId] = useState<string | null>(initialFolderId);
  const [reloadKey, setReloadKey] = useState(0);
  const [query, setQuery] = useState("");
  const [submittedQuery, setSubmittedQuery] = useState(globalSearch ?? "");
  const [filters, setFilters] = useState<DriveFilters>(emptyDriveFilters);
  const [searchScope, setSearchScope] = useState<SearchScope>(globalSearch === undefined ? "folder" : "everywhere");
  const [searchSort, setSearchSort] = useState<DriveSortState | null>(null);
  const onFolderShownRef = useRef(onFolderShown);
  onFolderShownRef.current = onFolderShown;

  const itemsState = useDriveItems(api, folderId, reloadKey, sort, globalSearch === undefined);
  const searchState = useDriveSearch(
    api,
    searchScope === "everywhere" ? null : folderId,
    submittedQuery,
    reloadKey,
    allSpacesLabel ? "all" : undefined,
  );
  const entries = useMemo(() => (itemsState.data?.items ?? []).map(entryFromItem), [itemsState.data]);
  const searchEntries = useMemo(() => {
    const found = entriesFromSearchItems(searchState.data?.items ?? []);
    if (!allSpacesLabel) return found;
    return found.map((entry) =>
      entry.spaceId
        ? { ...entry, reason: [allSpacesLabel(entry.spaceId), entry.reason].filter(Boolean).join(" · ") }
        : entry,
    );
  }, [allSpacesLabel, searchState.data]);
  const showingSearch = submittedQuery.trim().length > 0;
  const listedEntries = useMemo(
    () => (showingSearch ? (searchSort ? sortDriveEntries(searchEntries, searchSort) : searchEntries) : entries),
    [entries, searchEntries, searchSort, showingSearch],
  );
  const visibleEntries = useMemo(() => applyDriveFilters(listedEntries, filters), [filters, listedEntries]);
  const breadcrumbs = useMemo(
    () => normalizeBreadcrumbs(itemsState.data?.breadcrumbs, folderId),
    [folderId, itemsState.data?.breadcrumbs],
  );

  function showFolder(nextFolderId: string | null) {
    setFolderId(nextFolderId);
    setSubmittedQuery("");
    setQuery("");
    setSearchSort(null);
    setFilters(emptyDriveFilters);
    onFolderShownRef.current?.();
  }

  // The browser's back/forward (or a link) changed the URL: follow it without pushing another entry.
  const folderIdRef = useRef(folderId);
  folderIdRef.current = folderId;
  // biome-ignore lint/correctness/useExhaustiveDependencies: only a new URL folder should re-run this
  useEffect(() => {
    if (initialFolderId !== folderIdRef.current) {
      showFolder(initialFolderId);
    }
  }, [initialFolderId]);

  async function reload() {
    setReloadKey((current) => current + 1);
    await itemsState.refetch();
    if (submittedQuery) {
      await searchState.refetch();
    }
  }

  return {
    activeSort: showingSearch ? (searchSort ?? sort) : sort,
    breadcrumbs,
    bumpReloadKey: () => setReloadKey((current) => current + 1),
    clearSearch: () => {
      setQuery("");
      setSubmittedQuery("");
      setSearchSort(null);
    },
    entries,
    filters,
    folderId,
    hiddenByFilters: listedEntries.length - visibleEntries.length,
    itemsState,
    listedEntries,
    navigate: (nextFolderId, revealKey) => {
      showFolder(nextFolderId);
      onNavigate?.(nextFolderId, revealKey);
    },
    query,
    reload,
    reloadKey,
    searchScope,
    searchSorted: searchSort !== null,
    searchState,
    setFilters,
    setQuery,
    setSearchScope,
    setSearchSort,
    showingSearch,
    submitSearch: () => {
      setSearchSort(null);
      setSubmittedQuery(query);
    },
    visibleEntries,
  };
}

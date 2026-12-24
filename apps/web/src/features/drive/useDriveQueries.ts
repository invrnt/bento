import { useCallback, useEffect, useRef, useState } from "react";

import type { DriveApi, DriveItemsResponse, DriveSearchResponse, DriveSort, SortOrder } from "../../api/drive";

/** A folder listing loads every page up to this many entries (sorting and filtering need the whole folder). */
const maxListedEntries = 5000;

/** All pages of one folder, in the server's `sort`/`order`. */
async function listAll(
  api: DriveApi,
  folderId: string | null,
  sort?: { order: SortOrder; sort: DriveSort },
): Promise<DriveItemsResponse> {
  let page = await api.listItems({ folderId, limit: 200, order: sort?.order, sort: sort?.sort });
  const items = [...page.items];
  while (page.next_cursor && items.length < maxListedEntries) {
    page = await api.listItems({
      cursor: page.next_cursor,
      folderId,
      limit: 200,
      order: sort?.order,
      sort: sort?.sort,
    });
    items.push(...page.items);
  }
  return { ...page, items };
}

export type AsyncState<T> = {
  data: T | null;
  error: Error | null;
  loading: boolean;
  refetch: () => Promise<void>;
};

/** `enabled: false` lists nothing (the global results page shows no folder). */
export function useDriveItems(
  api: DriveApi,
  folderId: string | null,
  reloadKey: number,
  sort?: { order: SortOrder; sort: DriveSort },
  enabled = true,
): AsyncState<DriveItemsResponse> {
  const sortField = sort?.sort;
  const sortOrder = sort?.order;
  const [state, setState] = useState<Omit<AsyncState<DriveItemsResponse>, "refetch">>({
    data: null,
    error: null,
    loading: enabled,
  });
  const requestRef = useRef(0);

  const refetch = useCallback(async () => {
    if (!enabled) {
      return;
    }
    const request = ++requestRef.current;
    setState((current) => ({ ...current, error: null, loading: true }));
    try {
      const data = await listAll(
        api,
        folderId,
        sortField && sortOrder ? { order: sortOrder, sort: sortField } : undefined,
      );
      if (request === requestRef.current) setState({ data, error: null, loading: false });
    } catch (error) {
      if (request === requestRef.current) setState({ data: null, error: asError(error), loading: false });
    }
  }, [api, enabled, folderId, sortField, sortOrder]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: reloadKey is a deliberate re-run trigger; the effect does not read it
  useEffect(() => {
    void refetch();
  }, [refetch, reloadKey]);

  const processing = state.data?.items.some(
    (item) => item.type === "asset" && isProcessing(item.asset.processing_state),
  );

  // biome-ignore lint/correctness/useExhaustiveDependencies: state.data is a deliberate re-run trigger; the effect does not read it
  useEffect(() => {
    if (!processing) {
      return;
    }
    const timeout = window.setTimeout(async () => {
      const request = requestRef.current;
      try {
        const data = await listAll(
          api,
          folderId,
          sortField && sortOrder ? { order: sortOrder, sort: sortField } : undefined,
        );
        if (request === requestRef.current) setState({ data, error: null, loading: false });
      } catch {
        // Keep the current listing visible; the next explicit refresh can surface the error.
      }
    }, 2000);
    return () => window.clearTimeout(timeout);
  }, [api, folderId, processing, sortField, sortOrder, state.data]);

  return { ...state, refetch };
}

function isProcessing(state: string): boolean {
  return state === "created" || state === "blob_stored" || state.endsWith("_pending");
}

export function useDriveSearch(
  api: DriveApi,
  folderId: string | null,
  query: string,
  reloadKey: number,
  /** `all`, or nothing for the space of `api`. */
  space?: string,
): AsyncState<DriveSearchResponse> {
  const [state, setState] = useState<Omit<AsyncState<DriveSearchResponse>, "refetch">>({
    data: null,
    error: null,
    loading: false,
  });
  const requestRef = useRef(0);

  const refetch = useCallback(async () => {
    const request = ++requestRef.current;
    const normalizedQuery = query.trim();

    if (!normalizedQuery) {
      setState({ data: null, error: null, loading: false });
      return;
    }

    setState((current) => ({ ...current, error: null, loading: true }));
    try {
      const data = await api.search({ folderId, query: normalizedQuery, ...(space ? { space } : {}) });
      if (request === requestRef.current) setState({ data, error: null, loading: false });
    } catch (error) {
      if (request === requestRef.current) setState({ data: null, error: asError(error), loading: false });
    }
  }, [api, folderId, query, space]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: reloadKey is a deliberate re-run trigger; the effect does not read it
  useEffect(() => {
    void refetch();
  }, [refetch, reloadKey]);

  return { ...state, refetch };
}

function asError(error: unknown): Error {
  if (error instanceof Error) {
    return error;
  }

  return new Error(String(error));
}

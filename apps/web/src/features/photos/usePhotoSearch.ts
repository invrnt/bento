import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { PhotoAsset, PhotosApi } from "../../api/photos";
import { assetLocalDate } from "./dateGrouping";
import type { DayGroup } from "./timeline/types";
import type { TimelineQuery } from "./timeline/useTimeline";

/** The most photos a search shows (the search API's page limit). */
export const photoSearchLimit = 100;

type State = { assets: PhotoAsset[]; error: string | null; status: TimelineQuery["status"] };

const idle: State = { assets: [], error: null, status: "ready" };

/**
 * What `query` finds among the photos, as a timeline (newest day first) so the Photos grid, its selection, menus and
 * viewer show the results like any other list of photos. A blank query is an empty, ready timeline; a newer query
 * drops older responses.
 */
export function usePhotoSearch(api: Pick<PhotosApi, "getPhoto" | "searchPhotos">, query: string): TimelineQuery {
  const [state, setState] = useState<State>(idle);
  const [reloading, setReloading] = useState(false);
  const [reloadKey, setReloadKey] = useState(0);
  const { getPhoto, searchPhotos } = api;
  const trimmed = query.trim();
  const shownQuery = useRef("");

  // biome-ignore lint/correctness/useExhaustiveDependencies: reloadKey is a deliberate re-run trigger; the effect does not read it
  useEffect(() => {
    let active = true;
    const sameQuery = shownQuery.current === trimmed;
    shownQuery.current = trimmed;
    if (!trimmed) {
      setState(idle);
      setReloading(false);
      return () => {
        active = false;
      };
    }
    // A refresh keeps the results on screen; a new query starts over.
    setState((current) => (sameQuery && current.status === "ready" ? current : { ...idle, status: "loading" }));
    findPhotos({ getPhoto, searchPhotos }, trimmed)
      .then((assets) => {
        if (active) setState({ assets, error: null, status: "ready" });
      })
      .catch((error: unknown) => {
        if (active) {
          setState({ assets: [], error: error instanceof Error ? error.message : String(error), status: "error" });
        }
      })
      .finally(() => {
        if (active) setReloading(false);
      });
    return () => {
      active = false;
    };
  }, [getPhoto, reloadKey, searchPhotos, trimmed]);

  const refresh = useCallback(async () => {
    setReloading(true);
    setReloadKey((current) => current + 1);
  }, []);

  const patchAsset = useCallback((asset: PhotoAsset) => {
    setState((current) => ({
      ...current,
      assets: current.assets.map((item) => (item.id === asset.id ? asset : item)),
    }));
  }, []);

  const removeAssets = useCallback((ids: Iterable<string>) => {
    const removed = new Set(ids);
    setState((current) => ({ ...current, assets: current.assets.filter((item) => !removed.has(item.id)) }));
  }, []);

  const days = useMemo(() => groupByDay(state.assets), [state.assets]);

  return {
    days,
    error: state.error,
    fetchNext: noop,
    fetchingNext: false,
    hasMore: false,
    jumpTo: noop,
    patchAsset,
    refresh,
    reloading,
    removeAssets,
    startCursor: null,
    status: state.status,
  };
}

function noop() {}

/** The found photos with what the grid needs (size, date, favorite), which a search hit does not carry. */
async function findPhotos(api: Pick<PhotosApi, "getPhoto" | "searchPhotos">, query: string): Promise<PhotoAsset[]> {
  const response = await api.searchPhotos(query, { limit: photoSearchLimit });
  const ids = [...new Set(response.items.flatMap((item) => (item.asset_id ? [item.asset_id] : [])))];
  const loaded = await Promise.all(ids.map((id) => api.getPhoto(id).catch(() => null)));
  return loaded.filter((asset): asset is PhotoAsset => asset !== null);
}

/** Newest day first, and newest first inside a day, like the timeline. */
export function groupByDay(assets: PhotoAsset[]): DayGroup[] {
  const byDay = new Map<string, PhotoAsset[]>();
  for (const asset of assets) {
    const day = assetLocalDate(asset);
    byDay.set(day, [...(byDay.get(day) ?? []), asset]);
  }
  return [...byDay.entries()]
    .sort(([left], [right]) => right.localeCompare(left))
    .map(([date, dayAssets]) => ({
      assets: [...dayAssets].sort((left, right) => sortKey(right).localeCompare(sortKey(left))),
      date,
    }));
}

function sortKey(asset: PhotoAsset): string {
  return asset.taken_local ?? asset.created_at;
}

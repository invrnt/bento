import { useEffect, useState } from "react";
import type { PhotosApi, SearchPhotoResult } from "../../api/photos";

export type PhotoSearchState = "idle" | "loading" | "ready" | "error";

export type PhotoSearch = {
  results: SearchPhotoResult[];
  state: PhotoSearchState;
};

/** Searches photos for `query` (trimmed); a blank query is idle. A newer query drops older responses. */
export function usePhotoSearch(api: Pick<PhotosApi, "searchPhotos">, query: string): PhotoSearch {
  const [results, setResults] = useState<SearchPhotoResult[]>([]);
  const [state, setState] = useState<PhotoSearchState>("idle");

  const { searchPhotos } = api;

  useEffect(() => {
    let active = true;
    const trimmed = query.trim();
    if (!trimmed) {
      setResults([]);
      setState("idle");
      return () => {
        active = false;
      };
    }
    setState("loading");
    searchPhotos(trimmed)
      .then((response) => {
        if (!active) return;
        setResults(response.items);
        setState("ready");
      })
      .catch(() => {
        if (!active) return;
        setResults([]);
        setState("error");
      });
    return () => {
      active = false;
    };
  }, [searchPhotos, query]);

  return { results, state };
}

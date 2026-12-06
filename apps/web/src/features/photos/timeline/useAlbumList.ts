import { useCallback, useEffect, useRef, useState } from "react";

import type { Album, AlbumsApi } from "../../../api/albums";

export type AlbumList = {
  /** `null` until the first load finishes. */
  albums: Album[] | null;
  /** Fetches (or refreshes) the list; call it when a surface that shows albums opens. */
  load: () => void;
};

/** Albums for "Añadir a álbum" (bulk bar and context menus), loaded lazily and shared by both. */
export function useAlbumList(albumsApi: AlbumsApi): AlbumList {
  const [albums, setAlbums] = useState<Album[] | null>(null);
  const inFlight = useRef(false);
  const mounted = useRef(true);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const load = useCallback(() => {
    if (inFlight.current) return;
    inFlight.current = true;
    albumsApi
      .listAlbums({ limit: 100 })
      .then((response) => {
        if (mounted.current) setAlbums(response.albums);
      })
      .catch(() => {
        if (mounted.current) setAlbums((current) => current ?? []);
      })
      .finally(() => {
        inFlight.current = false;
      });
  }, [albumsApi]);

  return { albums, load };
}

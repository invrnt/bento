import { useEffect, useState } from "react";
import type { Album, AlbumsApi } from "../../api/albums";
import { t } from "../../i18n/dictionary";

export type AlbumsLoadState = "idle" | "loading" | "ready" | "error";

/** Server copy after a rename: keeps the cover the list already shows when the response has none. */
export function applyRename(albums: Album[], renamed: Album): Album[] {
  return albums.map((item) =>
    item.id === renamed.id ? { ...renamed, cover_asset: renamed.cover_asset ?? item.cover_asset } : item,
  );
}

/** A newly created album goes first; a repeated id replaces the older copy. */
export function prependAlbum(albums: Album[], album: Album): Album[] {
  return [album, ...albums.filter((item) => item.id !== album.id)];
}

/** Drops photos taken out of an album from its `asset_ids`. */
export function withoutAssets(album: Album, assetIds: readonly string[]): Album {
  return { ...album, asset_ids: album.asset_ids.filter((id) => !assetIds.includes(id)) };
}

function loadErrorMessage(caught: unknown): string {
  return caught instanceof Error ? caught.message : t("albums.loadError");
}

export type AlbumsList = {
  albums: Album[];
  /** Creates an album from a title (trimmed; blank titles are ignored). Resolves `true` when it was created. */
  create: (title: string) => Promise<boolean>;
  creating: boolean;
  error: string | null;
  loadState: AlbumsLoadState;
  removeAlbum: (album: Album) => void;
  renameAlbum: (album: Album) => void;
  retry: () => void;
};

/** The Álbumes grid: list, create and local updates after rename/delete. */
export function useAlbums(api: Pick<AlbumsApi, "createAlbum" | "listAlbums">): AlbumsList {
  const { listAlbums } = api;
  const [albums, setAlbums] = useState<Album[]>([]);
  const [loadState, setLoadState] = useState<AlbumsLoadState>("idle");
  const [creating, setCreating] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [refreshKey, setRefreshKey] = useState(0);

  // biome-ignore lint/correctness/useExhaustiveDependencies: refreshKey is a deliberate re-run trigger; the effect does not read it
  useEffect(() => {
    let active = true;

    async function loadAlbums() {
      setLoadState("loading");
      setError(null);
      try {
        const response = await listAlbums();
        if (active) {
          setAlbums(response.albums);
          setLoadState("ready");
        }
      } catch (caught) {
        if (active) {
          setError(loadErrorMessage(caught));
          setLoadState("error");
        }
      }
    }

    void loadAlbums();

    return () => {
      active = false;
    };
  }, [listAlbums, refreshKey]);

  async function create(title: string): Promise<boolean> {
    const trimmed = title.trim();
    if (!trimmed) {
      return false;
    }

    setCreating(true);
    try {
      const album = await api.createAlbum(trimmed);
      setAlbums((current) => prependAlbum(current, album));
      return true;
    } finally {
      setCreating(false);
    }
  }

  return {
    albums,
    create,
    creating,
    error,
    loadState,
    removeAlbum: (deleted) => setAlbums((current) => current.filter((item) => item.id !== deleted.id)),
    renameAlbum: (renamed) => setAlbums((current) => applyRename(current, renamed)),
    retry: () => setRefreshKey((value) => value + 1),
  };
}

export type AlbumResource = {
  album: Album | null;
  error: string | null;
  loadState: AlbumsLoadState;
  removeAssets: (assetIds: string[]) => void;
  renameAlbum: (renamed: Album) => void;
  retry: () => void;
};

/** One album for its timeline page. */
export function useAlbum(api: Pick<AlbumsApi, "getAlbum">, albumId: string): AlbumResource {
  const { getAlbum } = api;
  const [album, setAlbum] = useState<Album | null>(null);
  const [loadState, setLoadState] = useState<AlbumsLoadState>("idle");
  const [error, setError] = useState<string | null>(null);
  const [refreshKey, setRefreshKey] = useState(0);

  // biome-ignore lint/correctness/useExhaustiveDependencies: refreshKey is a deliberate re-run trigger; the effect does not read it
  useEffect(() => {
    let active = true;
    setLoadState("loading");
    setError(null);
    getAlbum(albumId)
      .then((response) => {
        if (!active) return;
        setAlbum(response);
        setLoadState("ready");
      })
      .catch((caught: unknown) => {
        if (!active) return;
        setError(loadErrorMessage(caught));
        setLoadState("error");
      });
    return () => {
      active = false;
    };
  }, [albumId, getAlbum, refreshKey]);

  return {
    album,
    error,
    loadState,
    removeAssets: (ids) => setAlbum((current) => (current ? withoutAssets(current, ids) : current)),
    renameAlbum: (renamed) =>
      setAlbum((current) => (current ? { ...current, title: renamed.title, updated_at: renamed.updated_at } : renamed)),
    retry: () => setRefreshKey((value) => value + 1),
  };
}

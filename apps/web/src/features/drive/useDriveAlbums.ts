import { useRef, useState } from "react";

import type { Album, AlbumsApi } from "../../api/albums";
import { showToast } from "../../components/Toast";
import { t } from "../../i18n/dictionary";
import { formatMessage } from "../../lib/format";
import type { AlbumsMenuState } from "./driveMenus";
import type { DriveEntry } from "./driveModel";

export type DriveAlbums = {
  /** Adds `entry` to `album` and confirms with a toast. */
  addToAlbum: (entry: DriveEntry, album: Album) => Promise<void>;
  albums: AlbumsMenuState;
  /** A new album goes first in the "Añadir a álbum" submenu. */
  albumCreated: (album: Album) => void;
  /** Fetches the albums once (again after an error), for the "Añadir a álbum" submenu. */
  loadAlbums: () => void;
};

/** The albums behind "Añadir a álbum" on photos and videos (Drive and Photos share asset ids). */
export function useDriveAlbums(albumsApi: Pick<AlbumsApi, "addAlbumItem" | "listAlbums">): DriveAlbums {
  const [albums, setAlbums] = useState<AlbumsMenuState>({ status: "idle" });
  const albumsRequestedRef = useRef(false);

  function loadAlbums() {
    if (albumsRequestedRef.current) {
      return;
    }
    albumsRequestedRef.current = true;
    setAlbums({ status: "loading" });
    albumsApi.listAlbums({ limit: 100 }).then(
      (response) => setAlbums({ albums: response.albums, status: "ready" }),
      () => {
        albumsRequestedRef.current = false;
        setAlbums({ status: "error" });
      },
    );
  }

  async function addToAlbum(entry: DriveEntry, album: Album) {
    try {
      const updated = await albumsApi.addAlbumItem(album.id, entry.id);
      setAlbums((current) =>
        current.status === "ready"
          ? { albums: current.albums.map((item) => (item.id === updated.id ? updated : item)), status: "ready" }
          : current,
      );
      showToast({
        message: formatMessage("drive.menu.addedToAlbum", { album: album.title, name: entry.name }),
        tone: "success",
      });
    } catch {
      showToast({ message: t("drive.menu.albumFailed"), tone: "danger" });
    }
  }

  return {
    addToAlbum,
    albumCreated: (album) =>
      setAlbums((current) =>
        current.status === "ready" ? { albums: [album, ...current.albums], status: "ready" } : current,
      ),
    albums,
    loadAlbums,
  };
}

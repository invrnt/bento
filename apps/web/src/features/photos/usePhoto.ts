import { useEffect, useState } from "react";
import type { Asset, PhotosApi } from "../../api/photos";

export type PhotoLoadState = "loading" | "ready" | "error";

export type PhotoResource = {
  asset: Asset | null;
  loadState: PhotoLoadState;
  setAsset: (asset: Asset) => void;
  toggleFavorite: (current: Asset) => Promise<void>;
};

/** One photo by id (the `/photos/:id` page), with its favorite toggle. */
export function usePhoto(api: Pick<PhotosApi, "getPhoto" | "toggleFavorite">, assetId: string): PhotoResource {
  const [asset, setAsset] = useState<Asset | null>(null);
  const [loadState, setLoadState] = useState<PhotoLoadState>("loading");

  const { getPhoto } = api;

  useEffect(() => {
    let active = true;

    async function loadPhoto() {
      setLoadState("loading");
      try {
        const response = await getPhoto(assetId);
        if (active) {
          setAsset(response);
          setLoadState("ready");
        }
      } catch {
        if (active) {
          setLoadState("error");
        }
      }
    }

    void loadPhoto();

    return () => {
      active = false;
    };
  }, [getPhoto, assetId]);

  async function toggleFavorite(current: Asset) {
    const updated = await api.toggleFavorite(current.id, !current.favorite);
    setAsset(updated);
  }

  return { asset, loadState, setAsset, toggleFavorite };
}

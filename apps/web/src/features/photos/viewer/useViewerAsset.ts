import { useEffect, useState } from "react";
import type { Asset, PhotosApi } from "../../../api/photos";

/** Layers the viewer's copies of an asset: a local edit beats the prop, detail-only fields come from GET. */
export function mergeViewerAsset(assetProp: Asset, override: Asset | null, detail: Asset | null): Asset {
  const base = override?.id === assetProp.id ? override : assetProp;
  return detail?.id === base.id
    ? {
        ...base,
        added_by: detail.added_by ?? base.added_by,
        previous_version_id: detail.previous_version_id,
        sources: detail.sources,
      }
    : base;
}

export type ViewerAsset = {
  actionError: boolean;
  /** Shows an edited copy (date edit, rotation) and reports it to the caller. */
  applyUpdate: (updated: Asset) => void;
  asset: Asset;
  rotate: () => Promise<void>;
  rotating: boolean;
};

/**
 * The asset the lightbox shows. Detail-only fields (sources, previous_version_id) are fetched from
 * GET /photos/{id} the first time the info panel opens for that asset.
 */
export function useViewerAsset(
  api: Pick<PhotosApi, "getPhoto" | "rotatePhoto">,
  assetProp: Asset,
  infoOpen: boolean,
  onAssetChange?: (asset: Asset) => void,
): ViewerAsset {
  const [override, setOverride] = useState<Asset | null>(null);
  const [detail, setDetail] = useState<Asset | null>(null);
  const [rotating, setRotating] = useState(false);
  const [actionError, setActionError] = useState(false);
  const asset = mergeViewerAsset(assetProp, override, detail);
  const { getPhoto } = api;

  // biome-ignore lint/correctness/useExhaustiveDependencies: assetProp is a deliberate re-run trigger; the effect does not read it
  useEffect(() => {
    setOverride(null);
  }, [assetProp]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: asset.id is a deliberate re-run trigger; the effect does not read it
  useEffect(() => {
    setActionError(false);
  }, [asset.id]);

  useEffect(() => {
    if (!infoOpen || detail?.id === asset.id) {
      return;
    }
    let active = true;
    getPhoto(asset.id)
      .then((response) => {
        if (active) {
          setDetail(response);
        }
      })
      .catch(() => undefined);
    return () => {
      active = false;
    };
  }, [getPhoto, asset.id, detail?.id, infoOpen]);

  function applyUpdate(updated: Asset) {
    setOverride(updated);
    onAssetChange?.(updated);
  }

  async function rotate() {
    setRotating(true);
    setActionError(false);
    try {
      applyUpdate(await api.rotatePhoto(asset.id, 90));
    } catch {
      setActionError(true);
    } finally {
      setRotating(false);
    }
  }

  return { actionError, applyUpdate, asset, rotate, rotating };
}

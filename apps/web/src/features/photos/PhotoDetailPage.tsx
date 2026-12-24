import type { PhotosApi } from "../../api/photos";
import { ErrorState, LoadingState } from "../../components/States";
import { t } from "../../i18n/dictionary";
import { useSpaceApis } from "../spaces/SpaceContext";
import { useEntitySpace } from "../spaces/useEntitySpace";
import { PhotoLightbox } from "./PhotoLightbox";
import { usePhoto } from "./usePhoto";

export type PhotoDetailPageProps = {
  api?: PhotosApi;
  assetId: string;
};

export function PhotoDetailPage({ api: givenApi, assetId }: PhotoDetailPageProps) {
  const spaceApis = useSpaceApis();
  const api = givenApi ?? spaceApis.photos;
  const { asset, loadState, setAsset, toggleFavorite } = usePhoto(api, assetId);
  const standing = useEntitySpace(asset?.space_id);

  if (loadState === "loading" || standing === "moving") {
    return <LoadingState label={t("photos.loading")} />;
  }

  if (loadState === "error" || !asset || standing === "gone") {
    return <ErrorState body={t("photos.loadError")} />;
  }

  return (
    <PhotoLightbox
      api={api}
      asset={asset}
      onAssetChange={setAsset}
      onClose={() => window.history.back()}
      onToggleFavorite={(current) => {
        void toggleFavorite(current);
      }}
    />
  );
}

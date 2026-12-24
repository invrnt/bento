import { PhotoDetailPage } from "../features/photos/PhotoDetailPage";
import { splitSpacePath } from "../lib/spacePath";

export function PhotoDetailRoute() {
  return <PhotoDetailPage assetId={assetIdFromPath("/photos/")} />;
}

function assetIdFromPath(prefix: string): string {
  return decodeURIComponent(splitSpacePath(window.location.pathname).pathname.replace(prefix, "").replace(/\/$/, ""));
}

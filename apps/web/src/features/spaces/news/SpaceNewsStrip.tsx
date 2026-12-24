import type { Space } from "../../../api/spaces";

export type SpaceNewsStripProps = {
  /** Shows a photo of the news in the viewer. */
  onOpenAsset: (assetId: string) => void;
  space: Space;
};

/** What others added since the last visit, above the timeline of Fotos. Placeholder of the frame (Stage 37). */
export function SpaceNewsStrip(_props: SpaceNewsStripProps) {
  return null;
}

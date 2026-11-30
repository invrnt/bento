import type { PhotoAsset, PhotoMemory, PhotoTimelinePage, TimelineFilter, TimelineMonth } from "../../../api/photos";

export type TimelineAsset = PhotoAsset;
export type TimelinePage = PhotoTimelinePage;
export type MemoryItem = PhotoMemory;
export type { TimelineFilter, TimelineMonth };

/** One local day of the merged timeline (`date` is `YYYY-MM-DD` from `taken_local`). */
export type DayGroup = {
  assets: TimelineAsset[];
  date: string;
};

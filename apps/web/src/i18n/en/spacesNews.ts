// English copy of the news strip;
// merged into `en` in ../dictionary.ts. Keep parity with ../es/spacesNews.ts.
import type { esSpacesNews } from "../es/spacesNews";

export const enSpacesNews: Record<keyof typeof esSpacesNews, string> = {
  "spaceNews.dismiss": "Hide this news",
  "spaceNews.files.one": "{count} file",
  "spaceNews.files.other": "{count} files",
  "spaceNews.items.one": "{count} item",
  "spaceNews.items.other": "{count} items",
  "spaceNews.label": "What’s new in {space}",
  "spaceNews.latest": "Showing the latest {count}.",
  "spaceNews.message": "{name} added {what}",
  "spaceNews.open": "View",
  "spaceNews.openFailed": "It could not be opened. It may no longer be in {space}.",
  "spaceNews.openItem": "Open {position} of {total}",
  "spaceNews.photos.one": "{count} photo",
  "spaceNews.photos.other": "{count} photos",
  "spaceNews.someone": "Someone",
};

import { SquareLibrary } from "lucide-react";

import { t } from "../../i18n/dictionary";
import { navigateTo } from "../../lib/navigation";

/** The albums a search found by their title, above the files and folders: each opens the album in Photos. */
export function AlbumResults({ albums }: { albums: Array<{ id: string; title: string }> }) {
  if (albums.length === 0) {
    return null;
  }

  return (
    <nav aria-label={t("search.albums.label")} className="flex flex-wrap items-center gap-2">
      <span className="text-sm text-ink-subtle">{t("search.albums.label")}</span>
      {albums.map((album) => {
        const href = `/albums/${encodeURIComponent(album.id)}`;
        return (
          <a
            className="focus-ring inline-flex h-8 max-w-full items-center gap-1.5 rounded-md border border-line bg-raised px-2.5 text-sm font-medium text-ink transition-colors duration-150 hover:border-line-strong hover:bg-hover"
            href={href}
            key={album.id}
            onClick={(event) => {
              if (event.metaKey || event.ctrlKey || event.shiftKey || event.button !== 0) {
                return;
              }
              event.preventDefault();
              navigateTo(href);
            }}
          >
            <SquareLibrary aria-hidden="true" className="size-4 shrink-0 text-ink-subtle" />
            <span className="truncate">{album.title}</span>
          </a>
        );
      })}
    </nav>
  );
}

import { SquareLibrary } from "lucide-react";

import { t } from "../../i18n/dictionary";
import { navigateTo, navigateToSpace } from "../../lib/navigation";
import { currentSpaceId, spaceHref } from "../../lib/spacePath";

/** The albums a search found by their title, above the files and folders: each opens the album in Photos. */
export function AlbumResults({
  albums,
  spaceLabel,
}: {
  albums: Array<{ id: string; spaceId?: string; title: string }>;
  /** Names the space of each result when the search was in all of them. */
  spaceLabel?: (spaceId: string) => string;
}) {
  if (albums.length === 0) {
    return null;
  }

  return (
    <nav aria-label={t("search.albums.label")} className="flex flex-wrap items-center gap-2">
      <span className="text-sm text-ink-subtle">{t("search.albums.label")}</span>
      {albums.map((album) => {
        const href = spaceHref(`/albums/${encodeURIComponent(album.id)}`, album.spaceId ?? currentSpaceId());
        const space = spaceLabel && album.spaceId ? spaceLabel(album.spaceId) : null;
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
              // A personal address has no prefix to keep it there: say the space.
              if (album.spaceId) navigateToSpace(album.spaceId, href);
              else navigateTo(href);
            }}
          >
            <SquareLibrary aria-hidden="true" className="size-4 shrink-0 text-ink-subtle" />
            <span className="truncate">{album.title}</span>
            {space ? <span className="shrink-0 text-xs text-ink-subtle">{space}</span> : null}
          </a>
        );
      })}
    </nav>
  );
}

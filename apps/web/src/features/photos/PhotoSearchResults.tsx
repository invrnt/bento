import { Images, Search, Sparkles } from "lucide-react";
import type { SearchPhotoResult } from "../../api/photos";
import { EmptyState, ErrorState, LoadingState } from "../../components/States";
import { Thumbnail } from "../../components/Thumbnail";
import { t } from "../../i18n/dictionary";
import type { PhotoSearchState } from "./usePhotoSearch";

export function PhotoSearchResults({
  items,
  onOpen,
  state,
}: {
  items: SearchPhotoResult[];
  onOpen: (result: SearchPhotoResult) => void;
  state: PhotoSearchState;
}) {
  if (state === "loading") {
    return <LoadingState className="min-h-24" label={t("photos.searching")} />;
  }
  if (state === "error") {
    return <ErrorState body={t("photos.searchError")} />;
  }
  if (state === "ready" && items.length === 0) {
    return (
      <EmptyState body={t("photos.searchEmptyBody")} icon={<Search />} size="sm" title={t("photos.searchEmptyTitle")} />
    );
  }
  if (items.length === 0) {
    return null;
  }

  return (
    <section aria-label={t("photos.searchResultsLabel")} className="grid gap-3">
      <div className="flex items-baseline gap-2">
        <h2 className="text-base font-semibold text-ink">{t("photos.searchResults")}</h2>
        <span className="text-sm tabular-nums text-ink-subtle">{items.length}</span>
      </div>
      <div className="grid gap-2 sm:grid-cols-2 xl:grid-cols-3">
        {items.map((item) => (
          <button
            className="focus-ring group/result grid grid-cols-[4rem_minmax(0,1fr)] items-center gap-3 rounded-lg border border-line bg-raised p-2 text-left shadow-xs transition-[border-color,box-shadow] duration-150 hover:border-line-strong hover:shadow-md"
            key={item.id}
            onClick={() => onOpen(item)}
            type="button"
          >
            <Thumbnail alt={item.title} className="rounded-sm" src={item.thumbnail_url ?? undefined}>
              <Images aria-hidden="true" className="size-5" />
            </Thumbnail>
            <span className="min-w-0">
              <span className="block truncate text-base font-medium text-ink">{item.title}</span>
              <span className="mt-0.5 flex gap-1.5 text-sm text-ink-muted">
                <Sparkles aria-hidden="true" className="mt-0.5 size-3.5 shrink-0 text-accent-ink" />
                <span className="line-clamp-2">{item.reason}</span>
              </span>
            </span>
          </button>
        ))}
      </div>
    </section>
  );
}

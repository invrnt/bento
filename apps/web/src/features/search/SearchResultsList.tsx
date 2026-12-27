import type { LucideIcon } from "lucide-react";
import { File, FileStack, FileText, Film, Folder, Image, ScanText, SquareLibrary } from "lucide-react";
import type { ReactElement, ReactNode } from "react";

import type { SearchHit, SearchResultType } from "../../api/search";
import { Card } from "../../components/Card";
import { Thumbnail } from "../../components/Thumbnail";
import { t } from "../../i18n/dictionary";
import { cx } from "../../lib/cx";
import { localizeMonthSubtitle } from "../../lib/format";
import { searchResultContext } from "../drive/driveModel";
import { sortSearchHits } from "./searchFilters";

export type SearchResultsListProps = {
  className?: string;
  items: SearchHit[];
  /** Makes each row open on click, Enter or Space (e.g. into Quick Look). */
  onOpenItem?: (item: SearchHit) => void;
  /** Controls at the end of each row, such as an actions menu. */
  renderItemActions?: (item: SearchHit) => ReactNode;
  /** Wraps each row's `<article>`, e.g. in a right-click menu (the article is a plain DOM element, fit for `asChild`). */
  wrapItem?: (item: SearchHit, row: ReactElement) => ReactNode;
};

const typeIcons: Record<SearchResultType, LucideIcon> = {
  album: SquareLibrary,
  asset: File,
  document: FileText,
  folder: Folder,
  ocr_block: ScanText,
  pdf_page: FileStack,
  photo: Image,
  video: Film,
};

/** One list in relevance order that scrolls with the page: no groups, no scores and no inner scroll areas. */
export function SearchResultsList({
  className,
  items,
  onOpenItem,
  renderItemActions,
  wrapItem,
}: SearchResultsListProps) {
  return (
    <Card
      aria-label={t("search.results.label")}
      as="section"
      className={cx("overflow-hidden", className)}
      padding="none"
    >
      {sortSearchHits(items).map((item, index) => (
        <SearchResultItem
          actions={renderItemActions?.(item)}
          first={index === 0}
          item={item}
          key={`${item.type}:${item.id}`}
          onOpen={onOpenItem}
          wrap={wrapItem}
        />
      ))}
    </Card>
  );
}

function SearchResultItem({
  actions,
  first,
  item,
  onOpen,
  wrap,
}: {
  actions?: ReactNode;
  first: boolean;
  item: SearchHit;
  onOpen?: (item: SearchHit) => void;
  wrap?: (item: SearchHit, row: ReactElement) => ReactNode;
}) {
  const TypeIcon = typeIcons[item.type] ?? File;
  // Where it is and, when the name is not what matched, why: the relevance score stays out of sight.
  const details = [localizeMonthSubtitle(item.subtitle), searchResultContext(item)].filter(Boolean).join(" · ");
  const row = (
    <article
      aria-label={[item.title, details].filter(Boolean).join(". ")}
      className={cx(
        "relative grid grid-cols-[3rem_minmax(0,1fr)_auto] items-center gap-3 px-4 py-2.5 transition-colors duration-150 hover:bg-hover",
        !first && "border-t border-line",
      )}
    >
      <Thumbnail alt={item.title} className="size-12 rounded-md" src={item.thumbnail_url ?? undefined}>
        <TypeIcon aria-hidden="true" className="size-5 text-ink-subtle" strokeWidth={1.75} />
      </Thumbnail>
      <div className="min-w-0">
        <h3 className="truncate text-base font-medium text-ink">
          {onOpen ? (
            // The stretched button makes the whole row open; actions sit above it.
            <button
              className="focus-ring rounded-xs text-left after:absolute after:inset-0 after:content-['']"
              onClick={() => onOpen(item)}
              type="button"
            >
              {item.title}
            </button>
          ) : (
            item.title
          )}
        </h3>
        {details ? <p className="truncate text-sm text-ink-muted">{details}</p> : null}
      </div>
      {actions ? <div className="relative z-10">{actions}</div> : <span />}
    </article>
  );

  return wrap ? wrap(item, row) : row;
}

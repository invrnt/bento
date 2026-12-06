import { ArrowUp } from "lucide-react";
import type { KeyboardEvent, MouseEvent, ReactNode } from "react";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";

import type { PhotoAsset } from "../../api/photos";
import { Button } from "../../components/Button";
import { CheckboxBox } from "../../components/Checkbox";
import type { MenuItem } from "../../components/Menu";
import { Spinner } from "../../components/Spinner";
import { useElementSize } from "../../components/useElementSize";
import { t } from "../../i18n/dictionary";
import { cx } from "../../lib/cx";
import { formatMessage, formatPlural } from "../../lib/format";
import { formatDayLabel, formatDayLong, formatMonthLabel, localDateString } from "./dateGrouping";
import { PhotoCard } from "./PhotoCard";
import type { TimelineLayout, TimelineRow } from "./timeline/rows";
import {
  buildLayout,
  columnsFor,
  monthAtOffset,
  moveFocus,
  rowAtOffset,
  tileSizeFor,
  visibleRowRange,
} from "./timeline/rows";
import type { SelectionState } from "./timeline/selection";
import { dayCheckState, hasSelection, isSelected } from "./timeline/selection";
import type { DayGroup } from "./timeline/types";

const gap = 4;
const fallbackSize = { height: 800, width: 1024 };

export type PhotoGridSelection = {
  click: (id: string, modifiers: { ctrl?: boolean; shift?: boolean }) => boolean;
  clear: () => void;
  range: (id: string) => void;
  selectAll: () => unknown;
  state: SelectionState;
  toggle: (id: string) => void;
};

export type PhotoGridProps = {
  days: DayGroup[];
  hasMore: boolean;
  /** Content above the first month (e.g. the Recuerdos card); scrolls with the grid. */
  header?: ReactNode;
  loadingMore?: boolean;
  menuFor?: (asset: PhotoAsset) => MenuItem[];
  onLoadMore: () => void;
  onOpen: (asset: PhotoAsset) => void;
  onScrollTargetDone?: () => void;
  onSelectDay: (date: string, checked: boolean) => void;
  onShowNewer?: () => void;
  onTrash: (focused: PhotoAsset) => void;
  onVisibleMonthChange?: (month: string | null) => void;
  /** Changing it scrolls back to the top (filter change, scrubber jump). */
  resetKey: string;
  /** Local day (`YYYY-MM-DD`) to scroll to once it is loaded. */
  scrollToDate?: string | null;
  selection: PhotoGridSelection;
  showFavoriteMarkers?: boolean;
  showNewer?: boolean;
};

/**
 * Virtualised timeline: rows are month headers, day headers and tile rows of
 * square thumbnails sized to the container width. Only visible rows mount.
 */
export function PhotoGrid({
  days,
  hasMore,
  header,
  loadingMore = false,
  menuFor,
  onLoadMore,
  onOpen,
  onScrollTargetDone,
  onSelectDay,
  onShowNewer,
  onTrash,
  onVisibleMonthChange,
  resetKey,
  scrollToDate,
  selection,
  showFavoriteMarkers = true,
  showNewer = false,
}: PhotoGridProps) {
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const headerRef = useRef<HTMLDivElement | null>(null);
  const size = useElementSize(scrollRef, fallbackSize);
  const headerHeight = useElementSize(headerRef, { height: 0, width: 0 }).height;
  const width = (size.width || fallbackSize.width) - 16;
  const viewport = size.height || fallbackSize.height;
  const [scrollTop, setScrollTop] = useState(0);
  const [focusIndex, setFocusIndex] = useState(0);
  const pendingFocus = useRef<number | null>(null);
  const frame = useRef<number | null>(null);
  const today = localDateString();

  const columns = columnsFor(width, gap);
  const tileSize = tileSizeFor(width, columns, gap);
  const layout = useMemo(
    () => buildLayout(days, { columns, gap, hasMore, showNewer, tileSize }),
    [columns, days, hasMore, showNewer, tileSize],
  );
  const orderedIds = useMemo(() => layout.assets.map((asset) => asset.id), [layout.assets]);
  const selecting = hasSelection(selection.state);
  const gridTop = Math.max(0, scrollTop - headerHeight);
  const [firstRow, lastRow] = visibleRowRange(layout, gridTop, viewport);
  const currentMonth = monthAtOffset(layout, gridTop);

  useEffect(() => {
    onVisibleMonthChange?.(currentMonth);
  }, [currentMonth, onVisibleMonthChange]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: resetKey is a deliberate re-run trigger; the effect does not read it
  useEffect(() => {
    if (scrollRef.current) scrollRef.current.scrollTop = 0;
    setScrollTop(0);
    setFocusIndex(0);
  }, [resetKey]);

  useEffect(() => {
    if (hasMore && !loadingMore && lastRow >= layout.rows.length - 4) {
      onLoadMore();
    }
  }, [hasMore, lastRow, layout.rows.length, loadingMore, onLoadMore]);

  // Scroll to a requested day, loading further pages while it is still older than what is loaded.
  useEffect(() => {
    if (!scrollToDate) return;
    const rowIndex = layout.rows.findIndex((row) => row.kind === "day" && row.date === scrollToDate);
    if (rowIndex >= 0) {
      const top = headerHeight + layout.offsets[rowIndex];
      if (scrollRef.current) scrollRef.current.scrollTop = top;
      setScrollTop(top);
      onScrollTargetDone?.();
      return;
    }
    const oldest = days[days.length - 1]?.date;
    if (hasMore && oldest && oldest > scrollToDate) {
      if (!loadingMore) onLoadMore();
    } else if (days.length > 0 || !hasMore) {
      onScrollTargetDone?.();
    }
  }, [days, hasMore, headerHeight, layout, loadingMore, onLoadMore, onScrollTargetDone, scrollToDate]);

  useLayoutEffect(() => {
    const index = pendingFocus.current;
    if (index === null) return;
    const element = scrollRef.current?.querySelector<HTMLElement>(`[data-photo-index="${index}"]`);
    if (element) {
      pendingFocus.current = null;
      element.focus({ preventScroll: true });
    }
  });

  useEffect(
    () => () => {
      if (frame.current !== null) cancelAnimationFrame(frame.current);
    },
    [],
  );

  function onScroll() {
    if (frame.current !== null) return;
    frame.current = requestAnimationFrame(() => {
      frame.current = null;
      setScrollTop(scrollRef.current?.scrollTop ?? 0);
    });
  }

  const focusAsset = useCallback(
    (index: number) => {
      const container = scrollRef.current;
      const rowIndex = layout.rowOfAsset[index];
      if (container && rowIndex !== undefined) {
        const top = headerHeight + layout.offsets[rowIndex];
        const bottom = top + layout.rows[rowIndex].height;
        // Keep the day header above the focused row visible when moving up.
        if (top - rowHeightsAbove(layout.rows, rowIndex) < container.scrollTop) {
          container.scrollTop = top - rowHeightsAbove(layout.rows, rowIndex);
        } else if (bottom > container.scrollTop + container.clientHeight) {
          container.scrollTop = bottom - container.clientHeight;
        }
        setScrollTop(container.scrollTop);
      }
      pendingFocus.current = index;
      setFocusIndex(index);
    },
    [headerHeight, layout],
  );

  const activate = useCallback(
    (asset: PhotoAsset, index: number, event: MouseEvent<HTMLElement>) => {
      setFocusIndex(index);
      const changed = selection.click(asset.id, { ctrl: event.ctrlKey || event.metaKey, shift: event.shiftKey });
      if (!changed) onOpen(asset);
    },
    [onOpen, selection],
  );

  const toggleFromCheck = useCallback(
    (asset: PhotoAsset, index: number, event: MouseEvent<HTMLElement>) => {
      setFocusIndex(index);
      if (event.shiftKey) selection.range(asset.id);
      else selection.toggle(asset.id);
    },
    [selection],
  );

  function onKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    const target = event.target as HTMLElement;
    const rawIndex = target.dataset.photoIndex;
    const ctrl = event.ctrlKey || event.metaKey;

    if (ctrl && event.key.toLowerCase() === "a") {
      event.preventDefault();
      void selection.selectAll();
      return;
    }
    if (event.key === "Escape" && selecting) {
      event.preventDefault();
      selection.clear();
      return;
    }
    if (rawIndex === undefined) return;
    const index = Number(rawIndex);
    const asset = layout.assets[index];
    if (!asset) return;

    switch (event.key) {
      case "ArrowDown":
      case "ArrowLeft":
      case "ArrowRight":
      case "ArrowUp":
      case "End":
      case "Home": {
        event.preventDefault();
        const next = moveFocus(layout, index, event.key as Parameters<typeof moveFocus>[2]);
        if (next < 0) return;
        if (event.shiftKey) selection.range(layout.assets[next].id);
        focusAsset(next);
        return;
      }
      case "Enter":
        event.preventDefault();
        onOpen(asset);
        return;
      case " ":
        event.preventDefault();
        if (event.shiftKey) selection.range(asset.id);
        else selection.toggle(asset.id);
        return;
      case "Delete":
      case "Backspace":
        event.preventDefault();
        onTrash(asset);
        return;
      default:
    }
  }

  const visible: TimelineRow[] = layout.rows.slice(firstRow, lastRow + 1);
  const stickyVisible = currentMonth !== null && gridTop > 0 && !isMonthRowAtTop(layout, gridTop);
  const tabIndexTarget = Math.min(focusIndex, Math.max(0, layout.assets.length - 1));

  return (
    <div className="absolute inset-0">
      {stickyVisible ? (
        <div
          aria-hidden="true"
          className="pointer-events-none absolute inset-x-0 top-0 z-20 flex h-11 items-center bg-surface/90 px-1 backdrop-blur-md"
        >
          <span className="text-md font-semibold tracking-tight text-ink first-letter:uppercase">
            {formatMonthLabel(currentMonth)}
          </span>
        </div>
      ) : null}
      <div
        className="absolute inset-0 overflow-y-auto overscroll-contain pr-4 [scrollbar-width:none] [&::-webkit-scrollbar]:hidden"
        onScroll={onScroll}
        ref={scrollRef}
      >
        <div ref={headerRef}>{header}</div>
        {/* biome-ignore lint/a11y/useSemanticElements: ARIA role on a styled/virtualized div; the native element would change layout, default styles or virtualization */}
        <div
          aria-label={t("photos.timelineLabel")}
          aria-multiselectable="true"
          aria-rowcount={layout.rows.length}
          className="relative"
          onKeyDown={onKeyDown}
          role="grid"
          style={{ height: layout.totalHeight }}
        >
          {visible.map((row, offset) => {
            const rowIndex = firstRow + offset;
            return (
              // biome-ignore lint/a11y/useFocusableInteractive: focus is managed by the grid/tree roving tabindex on a descendant or the container
              // biome-ignore lint/a11y/useSemanticElements: ARIA role on a styled/virtualized div; the native element would change layout, default styles or virtualization
              <div
                aria-rowindex={rowIndex + 1}
                className="absolute inset-x-0"
                key={row.key}
                role="row"
                style={{ height: row.height, transform: `translateY(${layout.offsets[rowIndex]}px)` }}
              >
                {renderRow(row)}
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );

  function renderRow(row: TimelineRow) {
    switch (row.kind) {
      case "newer":
        return (
          // biome-ignore lint/a11y/useSemanticElements: ARIA role on a styled/virtualized div; the native element would change layout, default styles or virtualization
          // biome-ignore lint/a11y/useFocusableInteractive: focus is managed by the grid/tree roving tabindex on a descendant or the container
          <div className="flex h-full items-center justify-center" role="gridcell">
            <Button leadingIcon={<ArrowUp />} onClick={onShowNewer} size="sm" variant="secondary">
              {t("photos.timeline.newest")}
            </Button>
          </div>
        );
      case "loader":
        return (
          // biome-ignore lint/a11y/useSemanticElements: ARIA role on a styled/virtualized div; the native element would change layout, default styles or virtualization
          // biome-ignore lint/a11y/useFocusableInteractive: focus is managed by the grid/tree roving tabindex on a descendant or the container
          <div className="flex h-full items-center justify-center text-ink-subtle" role="gridcell">
            <Spinner />
            <span className="sr-only">{t("photos.loading")}</span>
          </div>
        );
      case "month":
        return (
          // biome-ignore lint/a11y/useSemanticElements: ARIA role on a styled/virtualized div; the native element would change layout, default styles or virtualization
          // biome-ignore lint/a11y/useFocusableInteractive: focus is managed by the grid/tree roving tabindex on a descendant or the container
          <div className="flex h-full items-end pb-2" role="rowheader">
            <h2 className="text-xl font-semibold tracking-tight text-ink first-letter:uppercase">
              {formatMonthLabel(row.month)}
            </h2>
          </div>
        );
      case "day": {
        const dayIds = orderedIds.slice(row.start, row.start + row.count);
        const check = dayCheckState(selection.state, dayIds);
        const dayLabel = formatDayLabel(row.date, today);
        return (
          // biome-ignore lint/a11y/useSemanticElements: ARIA role on a styled/virtualized div; the native element would change layout, default styles or virtualization
          // biome-ignore lint/a11y/useFocusableInteractive: focus is managed by the grid/tree roving tabindex on a descendant or the container
          <div className="group/day flex h-full items-center gap-2" role="rowheader">
            <span
              className={cx(
                "transition-opacity duration-150",
                selecting || check !== "none"
                  ? "opacity-100"
                  : "opacity-0 group-hover/day:opacity-100 focus-within:opacity-100",
              )}
            >
              <CheckboxBox
                aria-label={formatMessage("photos.timeline.selectDay", { day: formatDayLong(row.date) })}
                checked={check === "all"}
                onChange={(event) => onSelectDay(row.date, event.currentTarget.checked)}
                ref={(element) => {
                  if (element) element.indeterminate = check === "some";
                }}
              />
            </span>
            <h3 className="text-sm font-medium text-ink-muted first-letter:uppercase">
              <span aria-hidden="true">{dayLabel}</span>
              <span className="sr-only">{formatDayLong(row.date)}</span>
            </h3>
            <span className="text-xs tabular-nums text-ink-subtle">
              {formatPlural(row.count, { one: "photos.timeline.count.one", other: "photos.timeline.count.other" })}
            </span>
          </div>
        );
      }
      case "tiles":
        return (
          <div className="flex" style={{ gap }}>
            {layout.assets.slice(row.start, row.start + row.count).map((asset, column) => {
              const index = row.start + column;
              return (
                <PhotoCard
                  asset={asset}
                  focused={index === tabIndexTarget}
                  index={index}
                  key={asset.id}
                  menuItems={menuFor?.(asset)}
                  onActivate={activate}
                  onFocusIndex={setFocusIndex}
                  onToggleSelect={toggleFromCheck}
                  selected={isSelected(selection.state, asset.id)}
                  selecting={selecting}
                  showFavoriteMarker={showFavoriteMarkers}
                  size={tileSize}
                />
              );
            })}
          </div>
        );
      default:
        return null;
    }
  }
}

/** Height of the day header right above a first tile row, so moving up reveals it. */
function rowHeightsAbove(rows: TimelineRow[], rowIndex: number): number {
  const previous = rows[rowIndex - 1];
  return previous && previous.kind === "day" ? previous.height : 0;
}

function isMonthRowAtTop(layout: TimelineLayout, top: number): boolean {
  const index = rowAtOffset(layout.offsets, top + 8);
  return layout.rows[index]?.kind === "month" && Math.abs(layout.offsets[index] - top) < 8;
}

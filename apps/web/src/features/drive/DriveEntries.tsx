import { FolderOpen, SearchX, X } from "lucide-react";
import type { ReactNode } from "react";

import { ActionContextMenu } from "../../components/ActionContextMenu";
import { Button } from "../../components/Button";
import type { MenuItem } from "../../components/Menu";
import { EmptyState, ErrorState, LoadingState } from "../../components/States";
import { VirtualGrid } from "../../components/VirtualGrid";
import { VirtualList } from "../../components/VirtualList";
import { t } from "../../i18n/dictionary";
import { cx } from "../../lib/cx";
import { DriveGridCard } from "./DriveEntryCards";
import { SelectAllBar } from "./DriveSelectionBars";
import { entryKey } from "./driveBrowserModel";
import type { EntryHandlers } from "./driveHandlers";
import type { DriveEntry } from "./driveModel";
import { DriveDetailsHeader } from "./explorer/DriveDetailsHeader";
import { DriveDetailsRow } from "./explorer/DriveDetailsRow";
import { DriveFilterChips } from "./explorer/DriveFilterChips";
import type { DriveDensity, DriveLayout, DriveSortState } from "./explorer/types";
import { emptyDriveFilters } from "./explorer/types";
import type { DriveFocus } from "./useDriveFocus";
import type { DriveListing } from "./useDriveListing";
import type { DriveSelection } from "./useDriveSelection";
import type { InlineRename } from "./useInlineRename";

type DriveEntriesProps = {
  backgroundMenu: () => MenuItem[];
  /** `entryKey`s cut with Mod+X: shown dimmed. */
  cutKeys: Set<string>;
  density: DriveDensity;
  /** The empty folder's ways to fill it. */
  emptyActions: ReactNode;
  focus: DriveFocus;
  /** Below the listing: the status bar. */
  footer: ReactNode;
  /** The results page of the app's search box: there is no folder to go back to, so its empty state says so. */
  globalSearch?: boolean;
  gridLayout: { gap: number; minColumnWidth: number; rowHeight: number };
  handlers: EntryHandlers;
  /** Above the listing: the root's "Acceso rápido". */
  header?: ReactNode;
  isPinned: (folderId: string) => boolean;
  layout: DriveLayout;
  listRowHeight: number;
  listing: DriveListing;
  onClearSearch: () => void;
  onSortChange: (sort: DriveSortState) => void;
  rename: InlineRename;
  selection: DriveSelection;
};

/** The listing column: filters, loading and error states, the empty state, and the grid or details view. */
export function DriveEntries({
  backgroundMenu,
  cutKeys,
  density,
  emptyActions,
  focus,
  footer,
  globalSearch = false,
  gridLayout,
  handlers,
  header,
  isPinned,
  layout,
  listRowHeight,
  listing,
  onClearSearch,
  onSortChange,
  rename,
  selection,
}: DriveEntriesProps) {
  const { hiddenByFilters, itemsState, searchState, showingSearch, visibleEntries } = listing;
  const { marquee } = selection;
  const filtered = hiddenByFilters > 0;

  const cardProps = (entry: DriveEntry, index: number) => ({
    cut: cutKeys.has(entryKey(entry)),
    density,
    entry,
    handlers,
    index,
    onRenameCancel: () => rename.cancel(entry),
    onRenameSubmit: (name: string) => void rename.submit(entry, name),
    onToggleSelection: selection.check,
    renaming: rename.renamingKey === entryKey(entry),
    searchMode: showingSearch,
    selected: selection.isSelected(entry),
    selectionMode: selection.selectionMode,
  });

  return (
    <div className="flex min-w-0 flex-1 flex-col gap-2">
      {header}
      {listing.listedEntries.length > 0 ? (
        <DriveFilterChips filters={listing.filters} onChange={listing.setFilters} />
      ) : null}
      {itemsState.loading && !itemsState.data ? <LoadingState label={t("drive.loading")} /> : null}
      {itemsState.error ? (
        <ErrorState
          body={itemsState.error.message}
          onRetry={() => void itemsState.refetch()}
          title={t("drive.error.title")}
        />
      ) : null}
      {searchState.loading ? (
        <LoadingState label={t(globalSearch ? "search.loading" : "drive.search.loading")} />
      ) : null}
      {searchState.error ? (
        <ErrorState
          body={searchState.error.message}
          onRetry={() => void searchState.refetch()}
          title={t("drive.error.title")}
        />
      ) : null}

      {!itemsState.loading &&
      !itemsState.error &&
      !(showingSearch && (searchState.loading || searchState.error)) &&
      visibleEntries.length === 0 ? (
        <ActionContextMenu disabled={showingSearch} items={backgroundMenu} label={t("drive.menu.background")}>
          <div className="flex flex-1 flex-col" data-testid="drive-empty">
            <EmptyState
              action={
                filtered ? (
                  <Button leadingIcon={<X />} onClick={() => listing.setFilters(emptyDriveFilters)}>
                    {t("drive.empty.clearFilters")}
                  </Button>
                ) : globalSearch ? null : showingSearch ? (
                  <Button leadingIcon={<X />} onClick={onClearSearch}>
                    {t("drive.search.clear")}
                  </Button>
                ) : (
                  emptyActions
                )
              }
              body={
                filtered
                  ? t("drive.empty.filteredBody")
                  : showingSearch
                    ? t(globalSearch ? "search.empty.global" : "drive.empty.searchBody")
                    : t("drive.empty.body")
              }
              className="flex-1"
              icon={showingSearch || filtered ? <SearchX /> : <FolderOpen />}
              title={
                filtered
                  ? t("drive.empty.filteredTitle")
                  : showingSearch
                    ? t("drive.empty.searchTitle")
                    : t("drive.empty.title")
              }
            />
          </div>
        </ActionContextMenu>
      ) : null}

      {visibleEntries.length > 0 ? (
        <>
          {layout === "list" ? (
            <DriveDetailsHeader
              allSelected={selection.allVisibleSelected}
              onSortChange={onSortChange}
              onToggleAll={selection.toggleAllVisible}
              searchMode={showingSearch}
              someSelected={selection.someVisibleSelected}
              sort={showingSearch && !listing.searchSorted ? null : listing.activeSort}
            />
          ) : (
            <SelectAllBar
              allVisibleSelected={selection.allVisibleSelected}
              count={visibleEntries.length}
              onToggleAll={selection.toggleAllVisible}
              someVisibleSelected={selection.someVisibleSelected}
            />
          )}
          <ActionContextMenu disabled={showingSearch} items={backgroundMenu} label={t("drive.menu.background")}>
            <div
              className={cx("relative min-h-[26rem] flex-1", marquee.box && "select-none")}
              data-testid="drive-entries"
              onFocusCapture={focus.onFocusCapture}
              onPointerDown={marquee.onPointerDown}
              ref={selection.areaRef}
            >
              {layout === "grid" ? (
                <VirtualGrid
                  fill
                  gap={gridLayout.gap}
                  getKey={(entry) => `${entry.kind}-${entry.id}`}
                  items={visibleEntries}
                  minColumnWidth={gridLayout.minColumnWidth}
                  renderItem={(entry, index) => (
                    <DriveGridCard
                      {...cardProps(entry, index)}
                      pinned={entry.kind === "folder" && isPinned(entry.id)}
                    />
                  )}
                  rowHeight={gridLayout.rowHeight}
                />
              ) : (
                <VirtualList
                  estimateSize={listRowHeight}
                  fill
                  getKey={(entry) => `${entry.kind}-${entry.id}`}
                  items={visibleEntries}
                  renderItem={(entry, index) => <DriveDetailsRow {...cardProps(entry, index)} />}
                />
              )}
              {marquee.box ? (
                <div
                  aria-hidden="true"
                  className="pointer-events-none absolute z-20 rounded-sm border border-accent bg-accent/15"
                  data-testid="drive-marquee"
                  style={marquee.box}
                />
              ) : null}
            </div>
          </ActionContextMenu>
        </>
      ) : null}
      {footer}
    </div>
  );
}

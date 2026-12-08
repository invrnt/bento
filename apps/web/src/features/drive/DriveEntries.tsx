import { FolderOpen, SearchX, X } from "lucide-react";
import type { ReactNode } from "react";

import type { DriveItemsResponse, DriveSearchResponse } from "../../api/drive";
import { ActionContextMenu } from "../../components/ActionContextMenu";
import { Button } from "../../components/Button";
import type { MenuItem } from "../../components/Menu";
import { EmptyState, ErrorState, LoadingState } from "../../components/States";
import { VirtualGrid } from "../../components/VirtualGrid";
import { VirtualList } from "../../components/VirtualList";
import { t } from "../../i18n/dictionary";
import { cx } from "../../lib/cx";
import { DriveGridCard, DriveListRow } from "./DriveEntryCards";
import { ListHeader, SelectAllBar } from "./DriveSelectionBars";
import type { LayoutMode } from "./driveBrowserModel";
import { gridMarqueeLayout, listMarqueeLayout } from "./driveBrowserModel";
import type { EntryHandlers } from "./driveHandlers";
import type { DriveEntry } from "./driveModel";
import type { AsyncState } from "./useDriveQueries";
import type { DriveSelection } from "./useDriveSelection";

type DriveEntriesProps = {
  backgroundMenu: () => MenuItem[];
  /** The empty folder's ways to fill it. */
  emptyActions: ReactNode;
  handlers: EntryHandlers;
  itemsState: AsyncState<DriveItemsResponse>;
  layout: LayoutMode;
  onClearSearch: () => void;
  searchState: AsyncState<DriveSearchResponse>;
  selection: DriveSelection;
  showingSearch: boolean;
  visibleEntries: DriveEntry[];
};

/** The listing column: loading and error states, the empty state, or the grid or list of entries. */
export function DriveEntries({
  backgroundMenu,
  emptyActions,
  handlers,
  itemsState,
  layout,
  onClearSearch,
  searchState,
  selection,
  showingSearch,
  visibleEntries,
}: DriveEntriesProps) {
  const { marquee } = selection;
  const renderCard = (entry: DriveEntry) => {
    const Card = layout === "grid" ? DriveGridCard : DriveListRow;
    return (
      <Card
        entry={entry}
        handlers={handlers}
        onToggleSelection={selection.toggle}
        searchMode={showingSearch}
        selected={selection.isSelected(entry)}
        selectionMode={selection.selectionMode}
      />
    );
  };

  return (
    <div className="flex min-w-0 flex-1 flex-col gap-2">
      {itemsState.loading && !itemsState.data ? <LoadingState label={t("drive.loading")} /> : null}
      {itemsState.error ? (
        <ErrorState
          body={itemsState.error.message}
          onRetry={() => void itemsState.refetch()}
          title={t("drive.error.title")}
        />
      ) : null}
      {searchState.loading ? <LoadingState label={t("drive.search.loading")} /> : null}
      {searchState.error ? (
        <ErrorState
          body={searchState.error.message}
          onRetry={() => void searchState.refetch()}
          title={t("drive.error.title")}
        />
      ) : null}

      {!itemsState.loading && !itemsState.error && visibleEntries.length === 0 ? (
        <ActionContextMenu disabled={showingSearch} items={backgroundMenu} label={t("drive.menu.background")}>
          <div className="flex flex-1 flex-col" data-testid="drive-empty">
            <EmptyState
              action={
                showingSearch ? (
                  <Button leadingIcon={<X />} onClick={onClearSearch}>
                    {t("drive.search.clear")}
                  </Button>
                ) : (
                  emptyActions
                )
              }
              body={showingSearch ? t("drive.empty.searchBody") : t("drive.empty.body")}
              className="flex-1"
              icon={showingSearch ? <SearchX /> : <FolderOpen />}
              title={showingSearch ? t("drive.empty.searchTitle") : t("drive.empty.title")}
            />
          </div>
        </ActionContextMenu>
      ) : null}

      {visibleEntries.length > 0 ? (
        <>
          <SelectAllBar
            allVisibleSelected={selection.allVisibleSelected}
            count={visibleEntries.length}
            onToggleAll={selection.toggleAllVisible}
            someVisibleSelected={selection.someVisibleSelected}
          />
          {layout === "list" ? <ListHeader /> : null}
          <ActionContextMenu disabled={showingSearch} items={backgroundMenu} label={t("drive.menu.background")}>
            <div
              className={cx("relative min-h-[26rem] flex-1", marquee.box && "select-none")}
              data-testid="drive-entries"
              onPointerDown={marquee.onPointerDown}
              ref={selection.areaRef}
            >
              {layout === "grid" ? (
                <VirtualGrid
                  fill
                  gap={gridMarqueeLayout.gap}
                  getKey={(entry) => `${entry.kind}-${entry.id}`}
                  items={visibleEntries}
                  minColumnWidth={gridMarqueeLayout.minColumnWidth}
                  renderItem={renderCard}
                  rowHeight={gridMarqueeLayout.rowHeight}
                />
              ) : (
                <VirtualList
                  estimateSize={listMarqueeLayout.rowHeight}
                  fill
                  getKey={(entry) => `${entry.kind}-${entry.id}`}
                  items={visibleEntries}
                  renderItem={renderCard}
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
    </div>
  );
}

import type { ReactNode } from "react";
import { useCallback, useState } from "react";

import type { PhotoAsset } from "../../api/photos";
import type { PhotoContextMenu } from "./PhotoCard";
import type { PhotoGridSelection } from "./PhotoGrid";
import { PhotoGrid } from "./PhotoGrid";
import { TimelineScrubber } from "./timeline/TimelineScrubber";
import type { TimelineMonth } from "./timeline/types";
import type { TimelineQuery } from "./timeline/useTimeline";

export type PhotoTimelineProps = {
  /** Scrolls with the grid, above the first month (Recuerdos card). */
  header?: ReactNode;
  menuFor?: (asset: PhotoAsset) => PhotoContextMenu;
  months: TimelineMonth[];
  onOpen: (asset: PhotoAsset) => void;
  onScrollTargetDone?: () => void;
  onSelectDay: (date: string, checked: boolean) => void;
  onTrash: (focused: PhotoAsset) => void;
  /** Identifies the current list (filter); changing it scrolls to the top. */
  resetKey: string;
  scrollToDate?: string | null;
  selection: PhotoGridSelection;
  showFavoriteMarkers?: boolean;
  timeline: TimelineQuery;
};

/** Virtualised grid plus the month scrubber; a scrubber jump restarts the list at that month. */
export function PhotoTimeline({
  header,
  menuFor,
  months,
  onOpen,
  onScrollTargetDone,
  onSelectDay,
  onTrash,
  resetKey,
  scrollToDate,
  selection,
  showFavoriteMarkers = true,
  timeline,
}: PhotoTimelineProps) {
  const [currentMonth, setCurrentMonth] = useState<string | null>(null);
  const { jumpTo } = timeline;

  const onJump = useCallback(
    (month: TimelineMonth) => {
      // The newest month restarts from the top so nothing above it is hidden.
      jumpTo(months[0]?.month === month.month ? null : month.first_cursor);
    },
    [jumpTo, months],
  );

  return (
    <div className="relative min-h-[26rem] flex-1">
      <PhotoGrid
        days={timeline.days}
        hasMore={timeline.hasMore}
        header={header}
        loadingMore={timeline.fetchingNext}
        menuFor={menuFor}
        onLoadMore={timeline.fetchNext}
        onOpen={onOpen}
        onScrollTargetDone={onScrollTargetDone}
        onSelectDay={onSelectDay}
        onShowNewer={() => jumpTo(null)}
        onTrash={onTrash}
        onVisibleMonthChange={setCurrentMonth}
        resetKey={`${resetKey}|${timeline.startCursor ?? ""}`}
        scrollToDate={scrollToDate}
        selection={selection}
        showFavoriteMarkers={showFavoriteMarkers}
        showNewer={timeline.startCursor !== null}
      />
      <TimelineScrubber currentMonth={currentMonth} months={months} onJump={onJump} />
    </div>
  );
}

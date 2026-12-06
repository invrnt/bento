import type { KeyboardEvent, PointerEvent } from "react";
import { useMemo, useRef, useState } from "react";

import { t } from "../../../i18n/dictionary";
import { cx } from "../../../lib/cx";
import { formatMessage, formatNumber } from "../../../lib/format";
import { formatMonthLabel, formatMonthShort } from "../dateGrouping";
import type { TimelineMonth } from "./types";

export type TimelineScrubberProps = {
  currentMonth: string | null;
  months: TimelineMonth[];
  onJump: (month: TimelineMonth) => void;
};

type Mark = { month: TimelineMonth; position: number };

/**
 * Month index on the right edge: positions are proportional to item counts so
 * dense months take more room. Drag or click to jump; as a slider it answers
 * to arrows (month), Page Up/Down (year), Home/End.
 */
export function TimelineScrubber({ currentMonth, months, onJump }: TimelineScrubberProps) {
  const trackRef = useRef<HTMLDivElement | null>(null);
  const [preview, setPreview] = useState<number | null>(null);
  const dragging = useRef(false);

  const marks = useMemo<Mark[]>(() => {
    const total = months.reduce((sum, month) => sum + Math.max(1, month.count), 0) || 1;
    let running = 0;
    return months.map((month) => {
      const position = running / total;
      running += Math.max(1, month.count);
      return { month, position };
    });
  }, [months]);

  const years = useMemo(() => {
    const labels: Array<{ position: number; year: string }> = [];
    let lastPosition = -1;
    for (const mark of marks) {
      const year = mark.month.month.slice(0, 4);
      if (labels[labels.length - 1]?.year === year) continue;
      // Skip labels that would overlap the previous one.
      if (mark.position - lastPosition < 0.035 && labels.length > 0) continue;
      labels.push({ position: mark.position, year });
      lastPosition = mark.position;
    }
    return labels;
  }, [marks]);

  if (months.length < 2) {
    return null;
  }

  const currentIndex = Math.max(
    0,
    months.findIndex((month) => month.month === currentMonth),
  );
  const shownIndex = preview ?? currentIndex;
  const shown = marks[shownIndex];

  function indexAt(clientY: number): number {
    const rect = trackRef.current?.getBoundingClientRect();
    if (!rect || rect.height <= 0) return currentIndex;
    const ratio = Math.min(1, Math.max(0, (clientY - rect.top) / rect.height));
    let found = 0;
    for (let index = 0; index < marks.length; index += 1) {
      if (marks[index].position <= ratio) found = index;
      else break;
    }
    return found;
  }

  function onPointerDown(event: PointerEvent<HTMLDivElement>) {
    dragging.current = true;
    event.currentTarget.setPointerCapture?.(event.pointerId);
    setPreview(indexAt(event.clientY));
  }

  function onPointerMove(event: PointerEvent<HTMLDivElement>) {
    if (dragging.current) setPreview(indexAt(event.clientY));
  }

  function onPointerUp(event: PointerEvent<HTMLDivElement>) {
    if (!dragging.current) return;
    dragging.current = false;
    const index = indexAt(event.clientY);
    setPreview(null);
    onJump(months[index]);
  }

  function onKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    const steps: Record<string, number> = { ArrowDown: 1, ArrowUp: -1, PageDown: 12, PageUp: -12 };
    let next: number | null = null;
    if (event.key in steps) next = currentIndex + steps[event.key];
    if (event.key === "Home") next = 0;
    if (event.key === "End") next = months.length - 1;
    if (next === null) return;
    event.preventDefault();
    onJump(months[Math.min(months.length - 1, Math.max(0, next))]);
  }

  return (
    <div
      aria-label={t("photos.scrubber.label")}
      aria-orientation="vertical"
      aria-valuemax={months.length}
      aria-valuemin={1}
      aria-valuenow={currentIndex + 1}
      aria-valuetext={formatMessage("photos.scrubber.value", {
        count: formatNumber(months[currentIndex].count),
        month: formatMonthLabel(months[currentIndex].month),
      })}
      className="focus-ring group/scrubber absolute inset-y-2 right-0 z-30 w-4 cursor-ns-resize touch-none select-none rounded-full"
      onKeyDown={onKeyDown}
      onPointerCancel={() => {
        dragging.current = false;
        setPreview(null);
      }}
      onPointerDown={onPointerDown}
      onPointerLeave={() => {
        if (!dragging.current) setPreview(null);
      }}
      onPointerMove={(event) => {
        if (dragging.current) onPointerMove(event);
        else if (event.pointerType === "mouse") setPreview(indexAt(event.clientY));
      }}
      onPointerUp={onPointerUp}
      ref={trackRef}
      role="slider"
      tabIndex={0}
    >
      <span aria-hidden="true" className="absolute inset-y-0 right-1.5 w-px bg-line" />
      {years.map((label) => (
        <span
          aria-hidden="true"
          className="absolute right-3 -translate-y-1/2 text-2xs tabular-nums text-ink-subtle opacity-0 transition-opacity duration-150 group-hover/scrubber:opacity-100 group-focus-visible/scrubber:opacity-100"
          key={label.year}
          style={{ top: `${label.position * 100}%` }}
        >
          {label.year}
        </span>
      ))}
      {shown ? (
        <span
          aria-hidden="true"
          className={cx(
            "absolute right-0 h-1 w-3 -translate-y-1/2 rounded-full bg-accent transition-[top] duration-100",
            preview === null && "opacity-70",
          )}
          style={{ top: `${shown.position * 100}%` }}
        />
      ) : null}
      {preview !== null && shown ? (
        <span
          aria-hidden="true"
          className="pointer-events-none absolute right-5 -translate-y-1/2 whitespace-nowrap rounded-md border border-line bg-raised px-2 py-1 text-sm font-medium text-ink shadow-md first-letter:uppercase"
          style={{ top: `${shown.position * 100}%` }}
        >
          {formatMonthShort(shown.month.month)}
        </span>
      ) : null}
    </div>
  );
}

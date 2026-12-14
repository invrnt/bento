import { ArrowDown, ArrowUp } from "lucide-react";
import { useEffect, useRef } from "react";

import type { DriveSort } from "../../../api/drive";
import { CheckboxBox } from "../../../components/Checkbox";
import type { MessageKey } from "../../../i18n/dictionary";
import { t } from "../../../i18n/dictionary";
import { cx } from "../../../lib/cx";
import type { DriveSortState } from "./types";

/**
 * Details view grid: checkbox | Nombre | Modificado (sm+) | Tipo (lg+) | Tamaño (sm+) | Estado | actions. Shared by
 * `DriveDetailsHeader` and `DriveDetailsRow`; below sm the actions column only fits the `…` menu.
 */
export const detailsColumns =
  "grid-cols-[1rem_minmax(0,1fr)_4rem_2rem] sm:grid-cols-[1rem_minmax(0,1fr)_8.5rem_6rem_4rem_6.5rem] lg:grid-cols-[1rem_minmax(0,1fr)_8.5rem_8rem_6rem_4rem_6.5rem]";

/** Clicking the active column flips the order; another column starts ascending (newest first for Modificado). */
export function nextDriveSort(current: DriveSortState | null, sort: DriveSort): DriveSortState {
  if (current?.sort === sort) {
    return { order: current.order === "asc" ? "desc" : "asc", sort };
  }
  return { order: sort === "modified" ? "desc" : "asc", sort };
}

export type DriveDetailsHeaderProps = {
  allSelected: boolean;
  onSortChange: (sort: DriveSortState) => void;
  onToggleAll: () => void;
  /** Search results are sorted client side; the header behaves the same. */
  searchMode: boolean;
  someSelected: boolean;
  /** Null: no column is the order (search results by relevance, until one is clicked). */
  sort: DriveSortState | null;
};

export function DriveDetailsHeader({
  allSelected,
  onSortChange,
  onToggleAll,
  searchMode,
  someSelected,
  sort,
}: DriveDetailsHeaderProps) {
  const selectAllRef = useRef<HTMLInputElement | null>(null);
  const indeterminate = someSelected && !allSelected;

  useEffect(() => {
    if (selectAllRef.current) {
      selectAllRef.current.indeterminate = indeterminate;
    }
  }, [indeterminate]);

  function column(field: DriveSort, label: MessageKey, className?: string, align: "end" | "start" = "start") {
    return (
      <SortableColumn
        active={sort?.sort === field}
        align={align}
        className={className}
        label={t(label)}
        onSort={() => onSortChange(nextDriveSort(sort, field))}
        order={sort?.order ?? "asc"}
      />
    );
  }

  return (
    // biome-ignore lint/a11y/useSemanticElements: a grid header row of a virtualized list, not a table or fieldset
    <div
      aria-label={t("drive.table.columns")}
      className={cx(
        "sticky top-0 z-10 grid h-9 items-center gap-3 border-b border-line bg-surface px-3 text-xs font-medium text-ink-subtle",
        detailsColumns,
      )}
      data-search-mode={searchMode ? "" : undefined}
      role="group"
    >
      <span className="inline-flex">
        <CheckboxBox
          aria-label={t("drive.selection.all")}
          boxClassName="rounded-[5px]"
          checked={allSelected}
          onChange={onToggleAll}
          ref={selectAllRef}
        />
      </span>
      {column("name", "drive.column.name", "pl-12")}
      {column("modified", "drive.column.modified", "hidden sm:flex")}
      {column("kind", "drive.column.kind", "hidden lg:flex")}
      {column("size", "drive.column.size", "hidden sm:flex", "end")}
      <span className="truncate text-center">{t("drive.table.status")}</span>
      <span />
    </div>
  );
}

function SortableColumn({
  active,
  align,
  className,
  label,
  onSort,
  order,
}: {
  active: boolean;
  align: "end" | "start";
  className?: string;
  label: string;
  onSort: () => void;
  order: DriveSortState["order"];
}) {
  const Arrow = order === "asc" ? ArrowUp : ArrowDown;
  return (
    // biome-ignore lint/a11y/useSemanticElements: a grid header row, not a table; aria-sort needs the columnheader role
    // biome-ignore lint/a11y/useFocusableInteractive: the sort button inside is the focusable control
    <div
      aria-sort={active ? (order === "asc" ? "ascending" : "descending") : "none"}
      className={cx("flex min-w-0", align === "end" ? "justify-end" : "justify-start", className)}
      role="columnheader"
    >
      <button
        className={cx(
          "focus-ring -mx-1 inline-flex min-w-0 items-center gap-1 rounded-xs px-1 py-0.5 transition-colors duration-150 hover:text-ink",
          active && "text-ink",
        )}
        onClick={onSort}
        type="button"
      >
        <span className="truncate">{label}</span>
        {active ? (
          <Arrow aria-hidden="true" className="size-3 shrink-0" data-sort-arrow={order} strokeWidth={2.25} />
        ) : null}
      </button>
    </div>
  );
}

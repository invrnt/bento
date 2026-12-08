import { ArrowDown, ArrowUp, ArrowUpDown, Check, ChevronDown } from "lucide-react";

import type { DriveSort, SortOrder } from "../../../api/drive";
import type { MenuItem } from "../../../components/Menu";
import { Menu } from "../../../components/Menu";
import type { MessageKey } from "../../../i18n/dictionary";
import { t } from "../../../i18n/dictionary";
import { formatMessage } from "../../../lib/format";
import type { DriveSortState } from "./types";

export type SortMenuProps = {
  onSortChange: (sort: DriveSortState) => void;
  sort: DriveSortState;
};

const fields: Array<{ label: MessageKey; value: DriveSort }> = [
  { label: "drive.toolbar.sort.field.name", value: "name" },
  { label: "drive.toolbar.sort.field.modified", value: "modified" },
  { label: "drive.toolbar.sort.field.kind", value: "kind" },
  { label: "drive.toolbar.sort.field.size", value: "size" },
];

const orderLabels: Record<SortOrder, MessageKey> = { asc: "drive.toolbar.sort.asc", desc: "drive.toolbar.sort.desc" };

/** Natural first order per field: names and types A→Z, dates and sizes newest/largest first. */
const defaultOrder: Record<DriveSort, SortOrder> = { kind: "asc", modified: "desc", name: "asc", size: "desc" };

/** Keeps menu labels aligned whether or not a row carries the check mark. */
function checkIcon(checked: boolean) {
  return checked ? <Check /> : <span className="inline-block size-4 shrink-0" />;
}

export function SortMenu({ onSortChange, sort }: SortMenuProps) {
  const fieldLabel = t(fields.find((field) => field.value === sort.sort)?.label ?? "drive.toolbar.sort.field.name");
  const items: MenuItem[] = [
    ...fields.map((field) => ({
      icon: checkIcon(field.value === sort.sort),
      id: `field-${field.value}`,
      label: t(field.label),
      onSelect: () =>
        onSortChange(
          field.value === sort.sort
            ? { order: sort.order === "asc" ? "desc" : "asc", sort: sort.sort }
            : { order: defaultOrder[field.value], sort: field.value },
        ),
    })),
    ...(["asc", "desc"] as const).map((order, index) => ({
      icon: checkIcon(order === sort.order),
      id: `order-${order}`,
      label: t(orderLabels[order]),
      onSelect: () => onSortChange({ order, sort: sort.sort }),
      separatorBefore: index === 0,
    })),
  ];

  return (
    <Menu
      items={items}
      label={formatMessage("drive.toolbar.sort.label", { field: fieldLabel, order: t(orderLabels[sort.order]) })}
      trigger={
        <>
          <ArrowUpDown aria-hidden="true" />
          <span className="hidden text-sm xl:inline">{t("drive.toolbar.sort.button")}</span>
          <span className="text-sm text-ink">{fieldLabel}</span>
          {sort.order === "asc" ? (
            <ArrowUp aria-hidden="true" className="text-ink" />
          ) : (
            <ArrowDown aria-hidden="true" className="text-ink" />
          )}
          <ChevronDown aria-hidden="true" />
        </>
      }
      triggerClassName="px-2"
      triggerVariant="ghost"
    />
  );
}

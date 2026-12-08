import { Check, ChevronDown, X } from "lucide-react";

import type { MenuItem } from "../../../components/Menu";
import { Menu } from "../../../components/Menu";
import { t } from "../../../i18n/dictionary";
import { cx } from "../../../lib/cx";
import { formatMessage } from "../../../lib/format";
import { kindLabels } from "../driveBrowserModel";
import type { FileTypeKind } from "../fileType";
import {
  filterableKinds,
  hasActiveFilters,
  modifiedFilterLabels,
  modifiedFilterOptions,
  sizeFilterLabels,
  sizeFilterOptions,
} from "./driveFilters";
import type { DriveFilters } from "./types";
import { emptyDriveFilters } from "./types";

/** Tipo / Modificado / Tamaño filter menus plus removable chips. Contract: docs/design/drive-explorer.md. */
export type DriveFilterChipsProps = {
  filters: DriveFilters;
  onChange: (filters: DriveFilters) => void;
};

const chipBase = "focus-ring h-7! rounded-full! px-3! text-sm! font-medium";
const chipIdle = "border-line! bg-raised! text-ink! hover:bg-subtle!";
const chipActive = "border-transparent! bg-accent-soft! text-accent-ink! hover:bg-accent-soft!";

/** Keeps menu rows aligned: a check for the chosen option, an empty slot otherwise. */
function checkIcon(checked: boolean) {
  return checked ? <Check /> : <span className="size-4" />;
}

function ChipTrigger({ label }: { label: string }) {
  return (
    <>
      <span>{label}</span>
      <ChevronDown aria-hidden="true" className="size-3.5! opacity-70" />
    </>
  );
}

function RemovableChip({ label, onRemove }: { label: string; onRemove: () => void }) {
  return (
    <button
      aria-label={formatMessage("drive.filters.remove", { label })}
      className="focus-ring inline-flex h-7 max-w-56 items-center gap-1 rounded-full bg-accent-soft pr-2 pl-3 text-sm font-medium text-accent-ink transition-colors duration-150 hover:bg-accent-soft/70"
      onClick={onRemove}
      type="button"
    >
      <span className="truncate">{label}</span>
      <X aria-hidden="true" className="size-3.5 shrink-0" />
    </button>
  );
}

export function DriveFilterChips({ filters, onChange }: DriveFilterChipsProps) {
  const selectedKinds = new Set(filters.kinds);

  function toggleKind(kind: FileTypeKind) {
    const kinds = selectedKinds.has(kind)
      ? filters.kinds.filter((current) => current !== kind)
      : filterableKinds.filter((current) => current === kind || selectedKinds.has(current));
    onChange({ ...filters, kinds });
  }

  const kindItems: MenuItem[] = [
    {
      icon: checkIcon(filters.kinds.length === 0),
      id: "any",
      label: t("drive.filters.kind.any"),
      onSelect: () => onChange({ ...filters, kinds: [] }),
    },
    ...filterableKinds.map((kind, index) => ({
      icon: checkIcon(selectedKinds.has(kind)),
      id: kind,
      label: t(kindLabels[kind]),
      onSelect: () => toggleKind(kind),
      separatorBefore: index === 0,
    })),
  ];

  const modifiedItems: MenuItem[] = modifiedFilterOptions.map((option) => ({
    icon: checkIcon(filters.modified === option),
    id: option,
    label: t(modifiedFilterLabels[option]),
    onSelect: () => onChange({ ...filters, modified: option }),
    separatorBefore: option === "today",
  }));

  const sizeItems: MenuItem[] = sizeFilterOptions.map((option) => ({
    icon: checkIcon(filters.size === option),
    id: option,
    label: t(sizeFilterLabels[option]),
    onSelect: () => onChange({ ...filters, size: option }),
    separatorBefore: option === "small",
  }));

  const kindLabel =
    filters.kinds.length > 0
      ? formatMessage("drive.filters.kindCount", { count: filters.kinds.length })
      : t("drive.filters.kind");
  const modifiedLabel = t("drive.filters.modified");
  const sizeLabel = t("drive.filters.size");
  const active = hasActiveFilters(filters);

  return (
    <div aria-label={t("drive.filters.label")} className="flex flex-wrap items-center gap-2" role="toolbar">
      <Menu
        align="start"
        items={kindItems}
        label={kindLabel}
        trigger={<ChipTrigger label={kindLabel} />}
        triggerClassName={cx(chipBase, filters.kinds.length > 0 ? chipActive : chipIdle)}
        triggerVariant="ghost"
      />
      <Menu
        align="start"
        items={modifiedItems}
        label={modifiedLabel}
        trigger={<ChipTrigger label={modifiedLabel} />}
        triggerClassName={cx(chipBase, filters.modified !== "any" ? chipActive : chipIdle)}
        triggerVariant="ghost"
      />
      <Menu
        align="start"
        items={sizeItems}
        label={sizeLabel}
        trigger={<ChipTrigger label={sizeLabel} />}
        triggerClassName={cx(chipBase, filters.size !== "any" ? chipActive : chipIdle)}
        triggerVariant="ghost"
      />

      {active ? <span aria-hidden="true" className="mx-1 h-4 w-px bg-line" /> : null}

      {filters.kinds.map((kind) => (
        <RemovableChip
          key={`kind:${kind}`}
          label={t(kindLabels[kind])}
          onRemove={() => onChange({ ...filters, kinds: filters.kinds.filter((current) => current !== kind) })}
        />
      ))}
      {filters.modified !== "any" ? (
        <RemovableChip
          label={t(modifiedFilterLabels[filters.modified])}
          onRemove={() => onChange({ ...filters, modified: "any" })}
        />
      ) : null}
      {filters.size !== "any" ? (
        <RemovableChip
          label={t(sizeFilterLabels[filters.size])}
          onRemove={() => onChange({ ...filters, size: "any" })}
        />
      ) : null}

      {active ? (
        <button
          aria-label={t("drive.filters.clearLabel")}
          className="focus-ring h-7 rounded-sm px-2 text-sm font-medium text-ink-muted transition-colors duration-150 hover:bg-hover hover:text-ink"
          onClick={() => onChange({ ...emptyDriveFilters, kinds: [] })}
          type="button"
        >
          {t("drive.filters.clear")}
        </button>
      ) : null}
    </div>
  );
}

import { Rows3, Rows4 } from "lucide-react";

import { SegmentedControl } from "../../../components/SegmentedControl";
import { t } from "../../../i18n/dictionary";
import { formatBytes, formatPlural } from "../../../lib/format";
import { formatShortcut } from "../../../lib/shortcuts";
import type { DriveDensity } from "./types";

export type DriveStatusBarProps = {
  cutCount: number;
  density: DriveDensity;
  hiddenByFilters: number;
  onDensityChange: (density: DriveDensity) => void;
  selectedBytes: number;
  selectedCount: number;
  total: number;
};

/** Slim bar under the listing: counts, selection size, filter and cut hints, density toggle. */
export function DriveStatusBar({
  cutCount,
  density,
  hiddenByFilters,
  onDensityChange,
  selectedBytes,
  selectedCount,
  total,
}: DriveStatusBarProps) {
  const totalText = formatPlural(total, { one: "drive.status.total.one", other: "drive.status.total.other" });
  const selectedText =
    selectedCount > 0
      ? [
          formatPlural(selectedCount, { one: "drive.status.selected.one", other: "drive.status.selected.other" }),
          selectedBytes > 0 ? `(${formatBytes(selectedBytes)})` : "",
        ]
          .filter(Boolean)
          .join(" ")
      : "";
  const hiddenText =
    hiddenByFilters > 0
      ? formatPlural(hiddenByFilters, { one: "drive.status.hidden.one", other: "drive.status.hidden.other" })
      : "";
  const cutText =
    cutCount > 0
      ? formatPlural(
          cutCount,
          { one: "drive.status.cut.one", other: "drive.status.cut.other" },
          { shortcut: formatShortcut("Mod+V") },
        )
      : "";

  return (
    <section
      aria-label={t("drive.status.label")}
      className="flex h-9 shrink-0 items-center gap-3 border-t border-line px-3.5 text-xs text-ink-subtle tabular-nums"
    >
      <output aria-live="polite" className="block min-w-0 flex-1 truncate">
        <span className="font-medium text-ink">{totalText}</span>
        {selectedText ? <span> · {selectedText}</span> : null}
        {hiddenText ? <span> · {hiddenText}</span> : null}
        {cutText ? <span> · {cutText}</span> : null}
      </output>
      <SegmentedControl<DriveDensity>
        ariaLabel={t("drive.status.density")}
        iconOnly
        onChange={onDensityChange}
        options={[
          { icon: <Rows3 />, label: t("drive.status.comfortable"), value: "comfortable" },
          { icon: <Rows4 />, label: t("drive.status.compact"), value: "compact" },
        ]}
        size="sm"
        value={density}
      />
    </section>
  );
}

import type { MessageKey } from "../../../i18n/dictionary";
import { t } from "../../../i18n/dictionary";
import { cx } from "../../../lib/cx";
import type { TimelineFilter } from "./types";

export type PhotoFilterChip = "all" | "favorites" | "videos" | "screenshots";

const chips: Array<{ label: MessageKey; value: PhotoFilterChip }> = [
  { label: "photos.filter.all", value: "all" },
  { label: "photos.filter.favorites", value: "favorites" },
  { label: "photos.filter.videos", value: "videos" },
  { label: "photos.filter.screenshots", value: "screenshots" },
];

export function FilterChips({
  onChange,
  value,
}: {
  onChange: (filter: TimelineFilter) => void;
  value: TimelineFilter;
}) {
  return (
    // biome-ignore lint/a11y/useSemanticElements: ARIA role on a styled/virtualized div; the native element would change layout, default styles or virtualization
    <div aria-label={t("photos.filter.label")} className="flex flex-wrap gap-1.5" role="group">
      {chips.map((chip) => {
        const active = chip.value === value;
        return (
          <button
            aria-pressed={active}
            className={cx(
              "focus-ring inline-flex h-8 items-center rounded-full border px-3 text-sm font-medium transition-colors duration-150",
              active
                ? "border-transparent bg-ink text-surface"
                : "border-line bg-raised text-ink-muted hover:border-line-strong hover:text-ink",
            )}
            key={chip.value}
            onClick={() => onChange(chip.value)}
            type="button"
          >
            {t(chip.label)}
          </button>
        );
      })}
    </div>
  );
}

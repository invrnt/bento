import { Check } from "lucide-react";
import { t } from "../../i18n/dictionary";
import { cx } from "../../lib/cx";
import { useCurrentSpace } from "./SpaceContext";

/** "Todos mis espacios": widens a search to every space. Nothing for someone who has only one. */
export function AllSpacesChip({ active, onChange }: { active: boolean; onChange: (active: boolean) => void }) {
  if (useCurrentSpace().sharedSpaces.length === 0) return null;
  return (
    <button
      aria-pressed={active}
      className={cx(
        "focus-ring inline-flex h-8 shrink-0 items-center gap-1.5 rounded-full border px-3 text-sm font-medium transition-colors duration-150",
        active
          ? "border-transparent bg-accent-soft text-accent-ink"
          : "border-line bg-raised text-ink-muted hover:border-line-strong hover:text-ink",
      )}
      onClick={() => onChange(!active)}
      type="button"
    >
      {active ? <Check aria-hidden="true" className="size-3.5" /> : null}
      {t("spaces.search.all")}
    </button>
  );
}
